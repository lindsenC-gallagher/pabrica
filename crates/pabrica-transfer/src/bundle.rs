//! The export file: one JSON header line, then the JSON body it describes.
//! The checksum finds damage. It does not prove who made the file.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const FORMAT: &str = "pabrica-config-export";
const VERSION: u32 = 1;
/// The largest file written or read.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER: usize = 1024;

pub type Secrets = BTreeMap<String, Zeroizing<String>>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: String,
    version: u32,
    bytes: usize,
    sha256: String,
}

/// No `Debug`: it holds secret values.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    pub files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: Secrets,
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The whole file, cleared from memory when dropped.
pub fn encode(body: &Body) -> Result<Zeroizing<Vec<u8>>, String> {
    // Room for the worst escaping, so growing never leaves a copy of a secret behind.
    let room = |m: usize| m * 6 + 16;
    let size = body
        .files
        .iter()
        .map(|(k, v)| room(k.len() + v.len()))
        .sum::<usize>()
        + body
            .secrets
            .iter()
            .map(|(k, v)| room(k.len() + v.len()))
            .sum::<usize>();
    let mut json = Zeroizing::new(Vec::with_capacity(size + 64));
    // serde's own message could quote a value.
    serde_json::to_writer(&mut *json, body).map_err(|_| "could not build the file".to_owned())?;
    if json.len() > MAX_BYTES - MAX_HEADER {
        return Err("The config is too large to export (over 16 MB).".into());
    }
    with_header(&json)
}

pub(crate) fn with_header(json: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
    let header = serde_json::to_string(&Header {
        format: FORMAT.into(),
        version: VERSION,
        bytes: json.len(),
        sha256: sha(json),
    })
    .map_err(|e| e.to_string())?;
    let mut out = Zeroizing::new(Vec::with_capacity(header.len() + 1 + json.len()));
    out.extend_from_slice(header.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(json);
    Ok(out)
}

/// Checks the file is an export this pabrica can read and is whole. No error quotes the file.
pub fn decode(bytes: &[u8]) -> Result<Body, String> {
    const NOT_ONE: &str = "This is not a pabrica export.";
    const DAMAGED: &str = "The file is damaged or was changed: its checksum does not match.";
    if bytes.len() > MAX_BYTES {
        return Err("The file is too large to be a pabrica export (over 16 MB).".into());
    }
    let end = (bytes.iter().take(MAX_HEADER))
        .position(|b| *b == b'\n')
        .ok_or(NOT_ONE)?;
    // Read loosely first: a newer version may have other fields.
    let head: serde_json::Value = serde_json::from_slice(&bytes[..end]).map_err(|_| NOT_ONE)?;
    if head["format"] != FORMAT {
        return Err(NOT_ONE.into());
    }
    if head["version"] != VERSION {
        return Err("A newer pabrica made this file. Update pabrica, then import it.".into());
    }
    let header: Header = serde_json::from_value(head).map_err(|_| NOT_ONE)?;
    let json = &bytes[end + 1..];
    if json.len() != header.bytes || sha(json) != header.sha256 {
        return Err(DAMAGED.into());
    }
    serde_json::from_slice(json)
        .map_err(|_| "The file is damaged: its contents do not read.".into())
}
