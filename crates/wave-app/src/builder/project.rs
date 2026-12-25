//! The app that a window builds, as `wavesrv` knows it: its code, how its
//! build goes and what it says.

use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::*;
use serde::Deserialize;
use wave_backend::rpc::{
    BuilderStatusData, CommandReadAppFileData, CommandStartBuilderData, CommandWriteAppGoFileData,
    CommandWriteAppSecretBindingsData, event,
};
use wave_backend::{Client, RpcError};

use crate::state::{Listener, call, listen};

/// Saving again within it starts the app only once.
const RESTART_DELAY: Duration = Duration::from_millis(800);
const DEBUG: &str = "[debug]";

pub enum ProjectEvent {
    /// The code in the file is another.
    Code,
    Output,
}

pub struct Project {
    pub client: Client,
    /// What `wavesrv` calls the window.
    pub builder: String,
    pub app: SharedString,
    pub status: Option<BuilderStatusData>,
    /// As it is in the file.
    pub code: SharedString,
    pub is_loading: bool,
    pub error: Option<SharedString>,
    /// Once it had some: a build that fails has no manifest.
    pub has_secrets: bool,
    output: Vec<String>,
    pub shows_debug: bool,
    _restart: Task<()>,
    _events: Vec<Listener>,
}

impl EventEmitter<ProjectEvent> for Project {}

impl Project {
    pub fn new(client: Client, builder: String, app: SharedString, cx: &mut Context<Self>) -> Self {
        let scope = format!("builder:{builder}");
        let events = vec![
            listen(cx, &client, event::BUILDERSTATUS, Some(&scope), |this, event, cx| {
                match BuilderStatusData::deserialize(&event.data) {
                    Ok(status) => this.set_status(status, cx),
                    Err(error) => tracing::warn!(%error, "unreadable state of a build"),
                }
            }),
            listen(cx, &client, event::BUILDEROUTPUT, Some(&scope), |this, event, cx| {
                #[derive(Default, Deserialize)]
                #[serde(default)]
                struct Said {
                    lines: Option<Vec<String>>,
                    reset: bool,
                }
                let Ok(said) = Said::deserialize(&event.data) else { return };
                if said.reset {
                    this.output.clear();
                }
                this.output.extend(said.lines.unwrap_or_default());
                cx.emit(ProjectEvent::Output);
            }),
            // The AI writes it too.
            listen(cx, &client, event::WAVEAPP_APPGOUPDATED, Some(&app), |this, _, cx| this.load(cx)),
        ];
        let mut this = Self {
            client,
            builder,
            app,
            status: None,
            code: SharedString::default(),
            is_loading: true,
            error: None,
            has_secrets: false,
            output: Vec::new(),
            shows_debug: false,
            _restart: Task::ready(()),
            _events: events,
        };
        this.load_state(cx);
        this
    }

    fn load_state(&mut self, cx: &mut Context<Self>) {
        let builder = self.builder.clone();
        let state = call(&self.client, move |client| {
            Ok((client.rpc().get_builder_status(&builder)?, client.rpc().get_builder_output(&builder)?))
        });
        cx.spawn(async move |this, cx| {
            let state = state.await;
            let _ = this.update(cx, |this, cx| {
                match state {
                    Ok((status, output)) => {
                        this.set_status(status.unwrap_or_default(), cx);
                        if this.output.is_empty() {
                            this.output = output;
                            cx.emit(ProjectEvent::Output);
                        }
                    }
                    Err(error) => tracing::warn!(%error, "the state of a build"),
                }
                this.load(cx);
            });
        })
        .detach();
    }

    fn set_status(&mut self, status: BuilderStatusData, cx: &mut Context<Self>) {
        // They may come out of order.
        if self.status.as_ref().is_some_and(|known| known.version != 0 && known.version >= status.version) {
            return;
        }
        self.has_secrets |= status.manifest.as_ref().is_some_and(|manifest| !manifest.secrets.is_empty());
        self.status = Some(status);
        cx.notify();
    }

    pub fn state(&self) -> &str {
        match self.status.as_ref().map(|status| status.status.as_str()) {
            None | Some("") => "init",
            Some(status) => status,
        }
    }

    /// Of the running app.
    pub fn port(&self) -> Option<i64> {
        let port = self.status.as_ref().map(|status| status.port).filter(|port| *port != 0);
        port.filter(|_| self.state() == "running")
    }

    pub fn fail(&mut self, what: &str, error: &str, cx: &mut Context<Self>) {
        self.error = Some(format!("Failed to {what}: {error}").into());
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let file = CommandReadAppFileData { app_id: self.app.to_string(), file_name: "app.go".into() };
        let code = call(&self.client, move |client| {
            let file = client.rpc().read_app_file(&file)?.unwrap_or_default();
            if file.not_found { Ok(String::new()) } else { decode(&file.data64) }
        });
        cx.spawn(async move |this, cx| {
            let code = code.await;
            let _ = this.update(cx, |this, cx| {
                this.is_loading = false;
                match code {
                    Ok(code) => {
                        this.error = None;
                        let is_code = !code.trim().is_empty();
                        this.set_code(code, cx);
                        if is_code && !matches!(this.state(), "running" | "building") {
                            this.start(cx);
                        }
                    }
                    Err(error) => this.fail("load app.go", &error.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_code(&mut self, code: String, cx: &mut Context<Self>) {
        self.code = code.into();
        cx.emit(ProjectEvent::Code);
        cx.notify();
    }

    /// `wavesrv` formats it, so what is stored may look different.
    pub fn save(&mut self, code: &str, cx: &mut Context<Self>) {
        let file = CommandWriteAppGoFileData { app_id: self.app.to_string(), data64: BASE64_STANDARD.encode(code) };
        let stored = call(&self.client, move |client| {
            decode(&client.rpc().write_app_go_file(&file)?.unwrap_or_default().data64)
        });
        cx.spawn(async move |this, cx| {
            let stored = stored.await;
            let _ = this.update(cx, |this, cx| match stored {
                Ok(code) => {
                    this.error = None;
                    this.set_code(code, cx);
                    this._restart = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(RESTART_DELAY).await;
                        let _ = this.update(cx, |this, cx| this.start(cx));
                    });
                }
                Err(error) => this.fail("save app.go", &error.to_string(), cx),
            });
        })
        .detach();
    }

    /// Builds and starts the app, which ends the one that runs.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let builder = CommandStartBuilderData { builder_id: self.builder.clone() };
        let started = call(&self.client, move |client| client.rpc().start_builder(&builder));
        cx.spawn(async move |this, cx| {
            if let Err(error) = started.await {
                let _ = this.update(cx, |this, cx| this.fail("start builder", &error.to_string(), cx));
            }
        })
        .detach();
    }

    /// Gives the app a secret of Wave's store under the name it asks for.
    pub fn bind_secret(&mut self, name: &str, cx: &mut Context<Self>) {
        let mut bindings = self.status.as_ref().map(|status| status.secret_bindings.clone()).unwrap_or_default();
        bindings.insert(name.into(), name.into());
        let data = CommandWriteAppSecretBindingsData { app_id: self.app.to_string(), bindings: bindings.clone() };
        let stored = call(&self.client, move |client| client.rpc().write_app_secret_bindings(&data));
        cx.spawn(async move |this, cx| {
            let stored = stored.await;
            let _ = this.update(cx, |this, cx| match stored {
                Ok(()) => {
                    if let Some(status) = &mut this.status {
                        status.secret_bindings = bindings;
                    }
                    this.error = None;
                    this.start(cx);
                    cx.notify();
                }
                Err(error) => this.fail("save secret bindings", &error.to_string(), cx),
            });
        })
        .detach();
    }

    /// What the build and the app said, as it is shown.
    pub fn output(&self) -> impl DoubleEndedIterator<Item = &str> {
        self.output.iter().map(String::as_str).filter(|line| self.shows_debug || is_said(line))
    }

    /// For the AI, which gets the empty lines as well.
    pub fn full_output(&self) -> String {
        let lines: Vec<_> = self.output.iter().map(String::as_str).filter(|line| !line.starts_with(DEBUG)).collect();
        lines.join("\n").trim().to_string()
    }
}

fn is_said(line: &str) -> bool {
    !line.starts_with(DEBUG) && !line.trim().is_empty()
}

fn decode(data64: &str) -> Result<String, RpcError> {
    let data = BASE64_STANDARD.decode(data64).map_err(|error| RpcError::Decode(error.to_string()))?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}
