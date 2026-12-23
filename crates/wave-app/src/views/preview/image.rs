//! A picture that can be enlarged and moved.

use std::io::Read as _;
use std::sync::Arc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;

use crate::icons::icon;
use crate::picture::Picture;
use crate::theme::Colors;

const MAX_ZOOM: f32 = 8.0;
const BUTTON_STEP: f32 = 1.6;
/// A file larger than this is no picture anybody can look at.
const MAX_BYTES: u64 = 512 * 1024 * 1024;

pub struct ImageView {
    client: Client,
    address: String,
    picture: Option<Picture>,
    error: Option<SharedString>,
    frame: Frame,
    area: Bounds<Pixels>,
    drag: Option<Point<Pixels>>,
    loading: Task<()>,
    drawing: Task<()>,
}

impl ImageView {
    pub fn new(client: Client, address: String, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            if let Some(picture) = this.picture.take() {
                cx.drop_image(picture.image, None);
            }
        })
        .detach();
        let mut this = Self {
            client,
            address,
            picture: None,
            error: None,
            frame: Frame::default(),
            area: Bounds::default(),
            drag: None,
            loading: Task::ready(()),
            drawing: Task::ready(()),
        };
        this.load(cx);
        this
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let (client, address, renderer) = (self.client.clone(), self.address.clone(), cx.svg_renderer());
        let picture = blocking::unblock(move || {
            let stream = client.stream_file(&address, None)?;
            let mut bytes = Vec::new();
            stream.body.take(MAX_BYTES).read_to_end(&mut bytes)?;
            Picture::decode(&stream.mime_type, bytes, &renderer)
        });
        self.loading = cx.spawn(async move |this, cx| {
            let picture = picture.await;
            let _ = this.update(cx, |this, cx| match picture {
                Ok(picture) => this.set_picture(picture, cx),
                Err(error) => {
                    this.error = Some(format!("The picture cannot be shown: {error:#}").into());
                    cx.notify();
                }
            });
        });
    }

    fn set_picture(&mut self, picture: Picture, cx: &mut Context<Self>) {
        self.error = None;
        if let Some(old) = self.picture.replace(picture) {
            cx.drop_image(old.image, None);
        }
        cx.notify();
    }

    fn zoom(&mut self, factor: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let from_center = at.map_or_else(Point::default, |at| (at - self.area.center()).map(f32::from));
        self.frame = self.frame.zoomed(factor, from_center);
        self.settle(cx);
    }

    /// Keeps the picture in sight, and draws it again when it needs more
    /// detail than it has.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(picture) = &self.picture else { return };
        let shown = fitted(picture.size, self.area.size);
        self.frame = self.frame.limited(shown.map(f32::from), self.area.size.map(f32::from));
        cx.notify();
        let scale = f32::from(shown.width) / f32::from(picture.size.width).max(1.0) * self.frame.zoom;
        let Some(drawing) = picture.drawing.clone().filter(|_| scale > picture.detail) else { return };
        let (detail, renderer) = (scale.log2().ceil().exp2(), cx.svg_renderer());
        let picture = blocking::unblock(move || Picture::draw(drawing, detail, &renderer));
        self.drawing = cx.spawn(async move |this, cx| {
            let Ok(picture) = picture.await else { return };
            let _ = this.update(cx, |this, cx| this.set_picture(picture, cx));
        });
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        self.zoom((f32::from(delta.y) * 0.005).exp(), Some(event.position), cx);
        cx.stop_propagation();
    }
}

/// How large and where the picture is, from the centre of the pane.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    zoom: f32,
    offset: Point<f32>,
}

impl Default for Frame {
    fn default() -> Self {
        Self { zoom: 1.0, offset: Point::default() }
    }
}

impl Frame {
    /// What is at `at` stays there.
    fn zoomed(self, factor: f32, at: Point<f32>) -> Self {
        let zoom = (self.zoom * factor).clamp(1.0, MAX_ZOOM);
        let ratio = zoom / self.zoom;
        let moved = |offset: f32, at: f32| at - (at - offset) * ratio;
        Self { zoom, offset: point(moved(self.offset.x, at.x), moved(self.offset.y, at.y)) }
    }

    /// Without space beside a picture that is larger than the pane.
    fn limited(self, picture: Size<f32>, pane: Size<f32>) -> Self {
        let limit = |offset: f32, picture: f32, pane: f32| {
            let room = ((picture * self.zoom - pane) / 2.0).max(0.0);
            offset.clamp(-room, room)
        };
        let x = limit(self.offset.x, picture.width, pane.width);
        Self { offset: point(x, limit(self.offset.y, picture.height, pane.height)), ..self }
    }
}

/// As large as it is, or smaller when the pane is.
fn fitted(picture: Size<Pixels>, pane: Size<Pixels>) -> Size<Pixels> {
    if picture.width <= px(0.0) || picture.height <= px(0.0) {
        return Size::default();
    }
    let scale = (pane.width / picture.width).min(pane.height / picture.height).min(1.0);
    picture.map(|side| side * scale)
}

impl Render for ImageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        // The size of the pane is known only while it is laid out.
        let measure = canvas(
            move |bounds, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.area != bounds {
                        let resized = this.area.size != bounds.size;
                        this.area = bounds;
                        if resized {
                            this.settle(cx);
                        }
                    }
                });
            },
            |_, _, _, _| {},
        );
        let picture = self.picture.as_ref().map(|picture| {
            let size = fitted(picture.size, self.area.size).map(|side| side * self.frame.zoom);
            let corner = self.area.size.center() - size.center() + self.frame.offset.map(px);
            let image = img(ImageSource::Render(Arc::clone(&picture.image)));
            image.id("picture").absolute().left(corner.x).top(corner.y).w(size.width).h(size.height)
        });
        let button = |id: &'static str, name: &str, label: &'static str| {
            Button::new(id).secondary().xsmall().icon(icon(name)).tooltip(label).accessibility_label(label)
        };
        let buttons = div()
            .absolute()
            .top_0()
            .right_0()
            .p(px(5.0))
            .flex()
            .gap_1()
            .child(button("zoom-in", "plus", "Zoom In").on_click(cx.listener(|this, _, _, cx| {
                this.zoom(BUTTON_STEP, None, cx);
            })))
            .child(button("zoom-out", "minus", "Zoom Out").on_click(cx.listener(|this, _, _, cx| {
                this.zoom(1.0 / BUTTON_STEP, None, cx);
            })))
            .child(button("zoom-reset", "rotate-left", "Reset Zoom").on_click(cx.listener(|this, _, _, cx| {
                this.frame = Frame::default();
                cx.notify();
            })));
        let error = self.error.clone().map(|error| {
            div().absolute().inset_0().flex().items_center().justify_center().p_4().text_sm().child(error)
        });
        div()
            .id("image")
            .role(Role::Image)
            .test_support()
            .relative()
            .size_full()
            .overflow_hidden()
            .text_color(colors.secondary_text)
            .child(measure.absolute().size_full())
            .children(picture)
            .children(error)
            .child(buttons)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| {
                    this.drag = Some(event.position);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(from) = this.drag else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    return this.drag = None;
                }
                this.drag = Some(event.position);
                this.frame.offset += (event.position - from).map(f32::from);
                this.settle(cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                this.zoom(1.0 + event.delta, Some(event.position), cx);
            }))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, size};

    use super::{Frame, fitted};

    #[test]
    fn a_picture_fits_but_does_not_grow() {
        let pane = size(px(100.0), px(100.0));
        assert_eq!(fitted(size(px(400.0), px(200.0)), pane), size(px(100.0), px(50.0)));
        assert_eq!(fitted(size(px(10.0), px(20.0)), pane), size(px(10.0), px(20.0)));
    }

    #[test]
    fn zooming_keeps_what_is_under_the_pointer() {
        let pointer = point(30.0, -10.0);
        let frame = Frame::default().zoomed(2.0, pointer);
        assert_eq!(frame, Frame { zoom: 2.0, offset: point(-30.0, 10.0) });
        assert_eq!(frame.zoomed(0.5, pointer), Frame::default());
        assert_eq!(Frame::default().zoomed(0.1, pointer), Frame::default());
        assert_eq!(Frame::default().zoomed(100.0, point(0.0, 0.0)).zoom, 8.0);
    }

    #[test]
    fn a_picture_cannot_be_moved_out_of_sight() {
        let frame = Frame { zoom: 2.0, offset: point(500.0, 500.0) };
        let limited = frame.limited(size(100.0, 40.0), size(100.0, 100.0));
        assert_eq!(limited.offset, point(50.0, 0.0));
    }
}
