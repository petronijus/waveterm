//! Seals Wave's secrets. `wavesrv` keeps them in one file of the configuration
//! and asks the application (`electronencrypt`, `electrondecrypt`) to close and
//! open it. The key is random and in the keychain of the system: Keychain on
//! macOS, the credential manager on Windows, the Secret Service on Linux.

mod electron;

use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::Value;
use wave_backend::rpc::{
    CommandElectronDecryptData, CommandElectronDecryptRtnData, CommandElectronEncryptData,
    CommandElectronEncryptRtnData,
};
use wave_backend::{Client, Request};

const KEYCHAIN_ITEM: &str = "https://waveterm.local/secrets";
const KEYCHAIN_USER: &str = "waveterm";
const KEY_LENGTH: usize = 32;
/// What `wavesrv` and the settings call the place of the key on Linux. Wave
/// warns about `basic_text` and `unknown`, which this app never uses.
const LINUX_STORAGE: &str = "secret_service";

enum Job {
    Seal(Request),
    Open(Request),
}

/// Answers `wavesrv` for as long as the connection lives. The keychain is
/// asked at the first secret, not at the start.
pub fn serve(client: &Client, cx: &mut App) -> Task<()> {
    let (sender, mut jobs) = unbounded();
    let opening = sender.clone();
    let commands = [
        client.serve("electronencrypt", move |request| drop(sender.unbounded_send(Job::Seal(request)))),
        client.serve("electrondecrypt", move |request| drop(opening.unbounded_send(Job::Open(request)))),
    ];
    cx.spawn(async move |cx| {
        let _commands = commands;
        let mut vault: Option<Arc<Vault>> = None;
        while let Some(job) = jobs.next().await {
            let ready = match &vault {
                Some(vault) => Ok(Arc::clone(vault)),
                None => Vault::unlock(cx).await.map(Arc::new),
            };
            vault = ready.as_ref().ok().cloned();
            cx.background_spawn(async move {
                let ready = ready.map_err(|error| error.context("encryption is not available"));
                let (request, answer) = match &job {
                    Job::Seal(request) => (request, ready.and_then(|vault| vault.seal_request(&request.data))),
                    Job::Open(request) => (request, ready.and_then(|vault| vault.open_request(&request.data))),
                };
                request.answer(answer.map_err(|error| format!("{error:#}")));
            })
            .detach();
        }
    })
}

struct Vault(LessSafeKey);

impl Vault {
    async fn unlock(cx: &mut AsyncApp) -> Result<Self> {
        // A check drives the app in an empty home, where asking the keychain
        // would open a dialog of the system on somebody's desktop.
        if cfg!(feature = "driver") && std::env::var_os("GPUI_KIT_DRIVER").is_some() {
            return Self::new(&random::<KEY_LENGTH>()?);
        }
        if let Some((_, key)) = cx.update(|cx| cx.read_credentials(KEYCHAIN_ITEM)).await? {
            return Self::new(&key);
        }
        let key = random::<KEY_LENGTH>()?;
        store(&key, cx).await?;
        // Another instance of the app may have been faster.
        let stored = cx.update(|cx| cx.read_credentials(KEYCHAIN_ITEM)).await?;
        Self::new(&stored.context("the keychain does not give the key back")?.1)
    }

    fn new(key: &[u8]) -> Result<Self> {
        let key = UnboundKey::new(&AES_256_GCM, key).map_err(|_| anyhow!("the key in the keychain is damaged"))?;
        Ok(Self(LessSafeKey::new(key)))
    }

    fn seal_request(&self, data: &Value) -> Result<Value> {
        let CommandElectronEncryptData { plain_text } = serde_json::from_value(data.clone())?;
        let cipher_text = BASE64_STANDARD.encode(self.seal(plain_text.into_bytes())?);
        Ok(serde_json::to_value(CommandElectronEncryptRtnData { cipher_text, storage_backend: storage() })?)
    }

    fn open_request(&self, data: &Value) -> Result<Value> {
        let CommandElectronDecryptData { cipher_text } = serde_json::from_value(data.clone())?;
        let sealed = BASE64_STANDARD.decode(cipher_text.trim())?;
        let opened = match self.open(sealed.clone()) {
            Err(_) if electron::is_sealed(&sealed) => electron::open(&sealed),
            opened => opened,
        };
        let plain_text = String::from_utf8(opened?)?;
        Ok(serde_json::to_value(CommandElectronDecryptRtnData { plain_text, storage_backend: storage() })?)
    }

    /// The nonce, then what it sealed. Random ones are safe for far more
    /// writes than a person makes.
    fn seal(&self, mut text: Vec<u8>) -> Result<Vec<u8>> {
        let nonce = random::<NONCE_LEN>()?;
        self.0
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut text)
            .map_err(|_| anyhow!("the secrets could not be sealed"))?;
        Ok([nonce.as_slice(), &text].concat())
    }

    fn open(&self, mut sealed: Vec<u8>) -> Result<Vec<u8>> {
        let wrong = || anyhow!("the secrets were sealed with another key");
        let (nonce, text) = sealed.split_at_mut_checked(NONCE_LEN).ok_or_else(wrong)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| wrong())?;
        self.0.open_in_place(nonce, Aad::empty(), text).map(|text| text.to_vec()).map_err(|_| wrong())
    }
}

/// Never over a key that is there: what it sealed would be lost.
#[cfg(target_os = "macos")]
async fn store(key: &[u8], cx: &mut AsyncApp) -> Result<()> {
    cx.update(|cx| cx.write_credentials_if_not_exists(KEYCHAIN_ITEM, KEYCHAIN_USER, key)).await.map(drop)
}

/// GPUI can only overwrite here. No key was there a moment ago, and a second
/// instance ends at the lock of the data directory before it has a secret.
#[cfg(not(target_os = "macos"))]
async fn store(key: &[u8], cx: &mut AsyncApp) -> Result<()> {
    cx.update(|cx| cx.write_credentials(KEYCHAIN_ITEM, KEYCHAIN_USER, key)).await
}

fn storage() -> String {
    if cfg!(target_os = "linux") { LINUX_STORAGE.into() } else { String::new() }
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).map_err(|_| anyhow!("the system gives no random numbers"))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{KEY_LENGTH, Vault, random};

    fn vault() -> Vault {
        Vault::new(&random::<KEY_LENGTH>().unwrap()).unwrap()
    }

    #[test]
    fn what_is_sealed_opens_with_the_same_key_only() {
        let vault = vault();
        let sealed = vault.seal_request(&json!({ "plaintext": "příklad" })).unwrap();
        assert!(!sealed.to_string().contains("příklad"));
        assert_eq!(vault.open_request(&sealed).unwrap()["plaintext"], "příklad");
        assert_ne!(vault.seal_request(&json!({ "plaintext": "příklad" })).unwrap(), sealed);
        assert!(self::vault().open_request(&sealed).is_err());
    }

    #[test]
    fn a_damaged_file_is_an_error() {
        let vault = vault();
        let mut sealed = vault.seal(b"text".to_vec()).unwrap();
        *sealed.last_mut().unwrap() ^= 1;
        assert!(vault.open(sealed).is_err());
        assert!(vault.open(vec![1, 2, 3]).is_err());
        assert!(vault.open_request(&json!({ "ciphertext": "not base64!" })).is_err());
    }
}
