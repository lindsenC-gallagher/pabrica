//! The export file: one JSON header line, then the JSON body it describes.
//! The checksum finds damage. It does not prove who made the file.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const FORMAT: &str = "pabrica-config-export";
const VERSION: u32 = 1;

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
    let header = serde_json::to_string(&Header {
        format: FORMAT.into(),
        version: VERSION,
        bytes: json.len(),
        sha256: sha(&json),
    })
    .map_err(|e| e.to_string())?;
    let mut out = Zeroizing::new(Vec::with_capacity(header.len() + 1 + json.len()));
    out.extend_from_slice(header.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(&json);
    Ok(out)
}
