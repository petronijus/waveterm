//! Fetching an update and proving that it is ours. All of it waits, so none of
//! it is for the interface's thread.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use minisign_verify::{PublicKey, Signature};
use ureq::Agent;

use super::release::Release;
use crate::{http, package};

const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// For the next piece of an answer. How long the whole download takes is up to
/// the line.
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
const TEXT_LIMIT: u64 = 8 << 20;
const PIECE: usize = 128 << 10;

/// It takes a proxy from the environment.
fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        Agent::config_builder()
            .tls_config(http::tls())
            .timeout_connect(Some(CONNECT_LIMIT))
            .timeout_per_read(Some(SILENCE_LIMIT))
            .user_agent(concat!("waveterm-next/", env!("CARGO_PKG_VERSION")))
            .build()
            .into()
    })
}

pub fn text(address: &str) -> Result<String> {
    let mut answer = agent().get(address).call().with_context(|| format!("no answer from {address}"))?;
    Ok(answer.body_mut().with_config().limit(TEXT_LIMIT).read_to_string()?)
}

/// The update's file in `directory`, with a signature by `key`. One that is
/// there from an earlier run is not fetched again.
pub fn fetch(release: &Release, key: &PublicKey, directory: &Path) -> Result<PathBuf> {
    let signature = Signature::decode(&text(&release.signature.address)?).context("unreadable signature")?;
    let expected = &release.package;
    // The signed comment is the file's name with its version. Without this an
    // old release with a hole could be offered as a new one.
    ensure!(
        signature.trusted_comment() == expected.name,
        "the signature is for {:?}, not for {}",
        signature.trusted_comment(),
        expected.name
    );
    fs::create_dir_all(directory)?;
    let file = directory.join(&expected.name);
    if !file.is_file() {
        download(&expected.address, expected.size, &directory.join("download"))?;
        fs::rename(directory.join("download"), &file)?;
    }
    if let Err(error) = verify(&file, &signature, key) {
        fs::remove_file(&file)?;
        return Err(error.context(format!("{} is not signed by us", expected.name)));
    }
    Ok(file)
}

fn download(address: &str, size: u64, file: &Path) -> Result<()> {
    let answer = agent().get(address).call().with_context(|| format!("no answer from {address}"))?;
    let mut body = answer.into_body().into_reader().take(size + 1);
    let mut output = File::create(file)?;
    let copied = io::copy(&mut body, &mut output).context("the download broke off")?;
    output.flush()?;
    if copied != size {
        let how = if copied < size { "only " } else { "more than " };
        bail!("the download has {how}{} of {size} bytes", copied.min(size));
    }
    Ok(())
}

fn verify(file: &Path, signature: &Signature, key: &PublicKey) -> Result<()> {
    let mut verifier = key.verify_stream(signature)?;
    let mut file = BufReader::with_capacity(PIECE, File::open(file)?);
    let mut piece = vec![0; PIECE];
    loop {
        match file.read(&mut piece)? {
            0 => return Ok(verifier.finalize()?),
            read => verifier.update(&piece[..read]),
        }
    }
}

/// The key that signs our releases. A build without `tools/package/update.pub`
/// has none and only tells about new versions.
pub fn key() -> Option<PublicKey> {
    if package::is_driven()
        && let Ok(key) = std::env::var("WAVETERM_NEXT_UPDATE_KEY")
    {
        return PublicKey::from_base64(&key).ok();
    }
    // `build.rs` has checked its form.
    option_env!("UPDATE_KEY").and_then(|key| PublicKey::from_base64(key).ok())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use minisign_verify::{PublicKey, Signature};

    use super::{key, verify};

    // From minisign's documentation: the file is `test`.
    const KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const SIGNATURE: &str = "untrusted comment: signature from minisign secret key\n\
        RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\n\
        trusted comment: timestamp:1633700835\tfile:test\tprehashed\n\
        wLMDjy9FLAuxZ3q4NlEvkgtyhrr0gtTu6KC4KBJdITbbOeAi1zBIYo0v4iTgt8jJpIidRJnp94ABQkJAgAooBQ==";

    #[test]
    fn a_file_must_be_what_was_signed() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("file");
        let key = PublicKey::from_base64(KEY).unwrap();
        let is_ours = |content: &str, signature: &str| {
            fs::write(&file, content).unwrap();
            verify(&file, &Signature::decode(signature).unwrap(), &key).is_ok()
        };
        assert!(is_ours("test", SIGNATURE));
        assert!(!is_ours("tesT", SIGNATURE));
        assert!(!is_ours("test", &SIGNATURE.replace("file:test", "file:best")));
    }

    /// A release that cannot read our signatures never gets another one. The
    /// sample is the text `test`, signed with the real key.
    #[test]
    fn our_own_key_is_understood() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let signature = Signature::decode(include_str!("testdata/sample.minisig")).unwrap();
        let key = key().expect("tools/package/update.pub");
        fs::write(file.path(), "test").unwrap();
        verify(file.path(), &signature, &key).unwrap();
        fs::write(file.path(), "tesT").unwrap();
        assert!(verify(file.path(), &signature, &key).is_err());
    }
}
