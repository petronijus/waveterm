//! Opens the secrets that Wave 0.14 sealed. That was an Electron app, and its
//! `safeStorage` is Chromium's `OSCrypt`: a mark of three letters, then AES with
//! a key that each system keeps in its own way. Only for reading: whatever is
//! sealed again has the key of `vault.rs`.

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
    /// `errSecItemNotFound`
    const NOT_FOUND: i32 = -25300;

    pub fn open(_: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        let password = password().context("the keychain does not give the key of the old app")?;
        blocks::open(&password, ROUNDS, sealed)
    }

    /// Electron adds a word to the account that Chromium would take. Before
    /// version 22 it did not, and it moves such a key only when it needs it.
    fn password() -> security_framework::base::Result<Vec<u8>> {
        let service = format!("{APP} Safe Storage");
        match get_generic_password(&service, &format!("{APP} Key")) {
            Err(error) if error.code() == NOT_FOUND => get_generic_password(&service, APP),
            found => found,
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::num::NonZeroU32;

    use anyhow::{Context as _, Result, anyhow};

    use super::{APP, blocks};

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
    use std::path::{Path, PathBuf};

    use anyhow::{Context as _, Result, anyhow, bail};
    use base64::Engine as _;
    use base64::prelude::BASE64_STANDARD;
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    /// Says that Windows sealed the key for the user.
    const MARK: &[u8] = b"DPAPI";

    pub fn open(mark: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if mark != b"v10" {
            bail!("nobody knows how they were sealed");
        }
        let roots = ["APPDATA", "LOCALAPPDATA"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
        open_with(states(roots), sealed)
    }

    /// Where the old app's settings can be. It is `%APPDATA%\Wave`; its source
    /// speaks of the other place, so whoever has both gets the one that fits.
    fn states(roots: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
        let files =
            roots.flat_map(|root| ["Wave", "waveterm/electron"].map(|name| root.join(name).join("Local State")));
        files.filter(|file| file.is_file()).collect()
    }

    fn open_with(states: Vec<PathBuf>, sealed: &[u8]) -> Result<Vec<u8>> {
        let mut failure = anyhow!("the settings of the old app, which have the key, are gone");
        for state in states {
            match key(&state).and_then(|key| open_text(&key, sealed)) {
                Ok(text) => return Ok(text),
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }

    fn open_text(key: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        let wrong = || anyhow!("the key does not open them");
        let mut text = sealed.to_vec();
        let (nonce, text) = text.split_at_mut_checked(NONCE_LEN).ok_or_else(wrong)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| wrong())?;
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| wrong())?);
        key.open_in_place(nonce, Aad::empty(), text).map(|text| text.to_vec()).map_err(|_| wrong())
    }

    fn key(state: &Path) -> Result<Vec<u8>> {
        let state: serde_json::Value = serde_json::from_slice(&std::fs::read(state)?)?;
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

    #[cfg(test)]
    mod tests {
        use std::fs;

        use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
        use windows::Win32::Security::Cryptography::CryptProtectData;
        use windows::core::PCWSTR;

        use super::*;

        const TEXT: &[u8] = "{\"TOKEN\":\"příklad\"}".as_bytes();

        /// What the old app leaves behind: its settings, with the key as Windows seals it.
        fn leave(root: &Path, name: &str, key: &[u8]) {
            let input =
                CRYPT_INTEGER_BLOB { cbData: u32::try_from(key.len()).unwrap(), pbData: key.as_ptr().cast_mut() };
            let mut output = CRYPT_INTEGER_BLOB::default();
            // SAFETY: as in `unseal`; the few bytes stay with the test.
            let sealed = unsafe {
                CryptProtectData(&raw const input, PCWSTR::null(), None, None, None, 0, &raw mut output).unwrap();
                std::slice::from_raw_parts(output.pbData, output.cbData as usize)
            };
            let key = BASE64_STANDARD.encode([MARK, sealed].concat());
            fs::create_dir_all(root.join(name)).unwrap();
            let state = serde_json::json!({ "os_crypt": { "encrypted_key": key } });
            fs::write(root.join(name).join("Local State"), state.to_string()).unwrap();
        }

        fn seal(key: &[u8]) -> Vec<u8> {
            let nonce = [7; NONCE_LEN];
            let mut text = TEXT.to_vec();
            let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap());
            key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut text).unwrap();
            [&nonce[..], &text].concat()
        }

        #[test]
        fn the_key_that_fits_is_taken_wherever_it_lies() {
            let root = tempfile::tempdir().unwrap();
            let open = || open_with(states([root.path().to_path_buf()].into_iter()), &seal(&[1; 32]));
            assert!(open().unwrap_err().to_string().contains("are gone"));
            leave(root.path(), "waveterm/electron", &[2; 32]);
            assert!(open().unwrap_err().to_string().contains("does not open them"));
            leave(root.path(), "Wave", &[1; 32]);
            assert_eq!(open().unwrap(), TEXT);
            leave(root.path(), "Wave", &[2; 32]);
            leave(root.path(), "waveterm/electron", &[1; 32]);
            assert_eq!(open().unwrap(), TEXT);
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
