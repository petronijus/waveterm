//! What the app draws from its own binary: GPUI Kit's icons, and Wave's.

use std::borrow::Cow;

use gpui_kit::assets::AllAssets;
use gpui_kit::{AssetSource, Result, SharedString};

const OWN: [(&str, &[u8]); 2] = [
    ("icons/wave-logo.svg", include_bytes!("../assets/wave-logo.svg")),
    ("icons/wave-workspace.svg", include_bytes!("../assets/wave-workspace.svg")),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match OWN.iter().find(|(own, _)| *own == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let own = OWN.iter().filter(|(own, _)| own.starts_with(path)).map(|(own, _)| (*own).into());
        Ok(AllAssets.list(path)?.into_iter().chain(own).collect())
    }
}
