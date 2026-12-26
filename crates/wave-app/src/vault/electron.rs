//! Opens the secrets that Wave 0.14 sealed. That was an Electron app, and its
//! `safeStorage` is Chromium's `OSCrypt`: a mark of three letters, then AES with
//! a key that each system keeps in its own way. Only for reading: whatever is
//! sealed again has the key of `vault.rs`.

#[cfg(not(target_os = "macos"))]
use anyhow::anyhow;
#[cfg(windows)]
use anyhow::bail;
use anyhow::{Context as _, Result};

/// The name of the old app, which its key is filed under.
#[cfg(not(windows))]
const APP: &str = "Wave";
const MARKS: [&[u8]; 2] = [b"v10", b"v11"];

pub fn is_sealed(data: &[u8]) -> bool {
    MARKS.iter().any(|mark| data.starts_with(mark))
}

pub fn open(data: &[u8]) -> Result<Vec<u8>> {
    let (mark, sealed) = data.split_at_checked(MARKS[0].len()).context("the secrets are cut short")?;
    system::open(mark, sealed).context("these secrets are from Wave 0.14")
}

/// AES in blocks, with a key made of a password: macOS and Linux.
#[cfg(unix)]
mod blocks {
    use std::num::NonZeroU32;

    use aes::Aes128;
    use aes::cipher::block_padding::Pkcs7;
    use aes::cipher::{BlockModeDecrypt as _, KeyIvInit as _};
    use anyhow::{Result, anyhow};
    use cbc::Decryptor;
    use ring::pbkdf2;

    const SALT: &[u8] = b"saltysalt";
    const START: [u8; 16] = [b' '; 16];

    pub fn open(password: &[u8], rounds: NonZeroU32, sealed: &[u8]) -> Result<Vec<u8>> {
        let mut key = [0; 16];
        pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA1, rounds, SALT, password, &mut key);
        let mut text = sealed.to_vec();
        let length = Decryptor::<Aes128>::new(&key.into(), &START.into())
            .decrypt_padded::<Pkcs7>(&mut text)
            .map_err(|_| anyhow!("the key does not open them"))?
            .len();
        text.truncate(length);
        Ok(text)
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::num::NonZeroU32;

    use anyhow::{Context as _, Result};
    use security_framework::passwords::get_generic_password;

    use super::{APP, blocks};

    pub const ROUNDS: NonZeroU32 = NonZeroU32::new(1003).unwrap();

    pub fn open(_: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        let password = get_generic_password(&format!("{APP} Safe Storage"), APP)
            .context("the keychain has no key of the old app")?;
        blocks::open(&password, ROUNDS, sealed)
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::num::NonZeroU32;

    use super::{APP, Context as _, Result, anyhow, blocks};

    pub const ROUNDS: NonZeroU32 = NonZeroU32::MIN;
    /// What Chromium takes when the desktop has no place for a key.
    pub const NO_PLACE: &[u8] = b"peanuts";

    pub fn open(mark: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if mark == b"v10" {
            return blocks::open(NO_PLACE, ROUNDS, sealed);
        }
        let password = futures::executor::block_on(password())?;
        blocks::open(&password, ROUNDS, sealed)
    }

    async fn password() -> Result<Vec<u8>> {
        let service = oo7::dbus::Service::new().await.context("this desktop has no Secret Service")?;
        let keyring = service.default_collection().await?;
        keyring.unlock(None).await?;
        let found = keyring.search_items(&[("application", APP)]).await?;
        let item = found.first().ok_or_else(|| {
            anyhow!("the keyring has no key of the old app; one in KWallet cannot be read, so enter the secrets again")
        })?;
        Ok(item.secret().await?.as_bytes().to_vec())
    }
}

#[cfg(windows)]
mod system {
    use std::path::PathBuf;

    use base64::Engine as _;
    use base64::prelude::BASE64_STANDARD;
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    use super::{Context as _, Result, anyhow, bail};

    /// Says that Windows sealed the key for the user.
    const MARK: &[u8] = b"DPAPI";

    pub fn open(mark: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if mark != b"v10" {
            bail!("nobody knows how they were sealed");
        }
        let wrong = || anyhow!("the key does not open them");
        let mut text = sealed.to_vec();
        let (nonce, text) = text.split_at_mut_checked(NONCE_LEN).ok_or_else(wrong)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| wrong())?;
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key()?).map_err(|_| wrong())?);
        key.open_in_place(nonce, Aad::empty(), text).map(|text| text.to_vec()).map_err(|_| wrong())
    }

    fn key() -> Result<Vec<u8>> {
        let file = ["LOCALAPPDATA", "APPDATA"]
            .into_iter()
            .filter_map(|name| Some(PathBuf::from(std::env::var_os(name)?).join("waveterm/electron/Local State")))
            .find(|file| file.is_file())
            .context("the settings of the old app, which have the key, are gone")?;
        let state: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        let sealed = state["os_crypt"]["encrypted_key"].as_str().context("the old app had no key")?;
        let sealed = BASE64_STANDARD.decode(sealed)?;
        unseal(sealed.strip_prefix(MARK).context("the key of the old app is damaged")?)
    }

    fn unseal(sealed: &[u8]) -> Result<Vec<u8>> {
        // Windows only reads it.
        let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(sealed.len())?, pbData: sealed.as_ptr().cast_mut() };
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `input` names `sealed`, which outlives the call; `output` is
        // written by it, and the rest may be left out.
        unsafe { CryptUnprotectData(&raw const input, None, None, None, None, 0, &raw mut output) }
            .context("Windows does not open the key of the old app")?;
        // SAFETY: after a success Windows has put that many bytes there, and
        // whoever asked has to free them, once.
        unsafe {
            let key = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(Some(HLOCAL(output.pbData.cast())));
            Ok(key)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use base64::Engine as _;
    use base64::prelude::BASE64_STANDARD;

    use super::{blocks, is_sealed, system};

    // Made with OpenSSL, not with the code above.
    #[cfg(target_os = "macos")]
    const SEALED: &str = "djEwaCJTcUDWooDTT+b5A0fPZNrGCTQqQLutXtyuwt9rDS8=";
    #[cfg(target_os = "linux")]
    const SEALED: &str = "djExdRiXA3h6qPQA+dduQbyyFz6m3Mw0ioTp4zoY5DDJORM=";
    const PASSWORD: &[u8] = b"c2VjcmV0IG9mIHRoZSBrZXljaGFpbg==";
    const TEXT: &str = r#"{"TOKEN":"příklad"}"#;

    #[test]
    fn what_the_old_app_sealed_is_opened() {
        let sealed = BASE64_STANDARD.decode(SEALED).unwrap();
        assert!(is_sealed(&sealed));
        assert_eq!(blocks::open(PASSWORD, system::ROUNDS, &sealed[3..]).unwrap(), TEXT.as_bytes());
        assert!(blocks::open(b"another", system::ROUNDS, &sealed[3..]).is_err());
        assert!(blocks::open(PASSWORD, system::ROUNDS, &sealed[3..20]).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_desktop_without_a_keyring_needs_no_password() {
        let sealed = BASE64_STANDARD.decode("djEw1U9yDwT3XEbZy8iIZsj1HBpNuy0Jos48nx62ilxVpDw=").unwrap();
        assert_eq!(super::open(&sealed).unwrap(), TEXT.as_bytes());
    }
}
