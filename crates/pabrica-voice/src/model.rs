//! The whisper model files: which ones, where they go, and the download.
//!
//! The download asks for the file in ranges through pabrica's [`HttpTransport`], so the proxy
//! and CA settings apply, each request stays under the transport's timeout, progress shows
//! between ranges, and a cut download carries on from its `.part` file.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use pabrica_integrations::{HttpRequest, HttpTransport, Method};
use sha2::{Digest, Sha256};

use crate::VoiceError;

/// The bytes asked for per request: a few seconds each on a slow line.
const CHUNK: u64 = 8 * 1024 * 1024;

/// A whisper.cpp model, English only: smaller and faster than the multilingual ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    TinyEn,
    BaseEn,
    SmallEn,
}

impl Model {
    pub const ALL: [Model; 3] = [Model::TinyEn, Model::BaseEn, Model::SmallEn];

    /// The name in config, `voice.model`.
    pub fn slug(self) -> &'static str {
        match self {
            Model::TinyEn => "tiny.en",
            Model::BaseEn => "base.en",
            Model::SmallEn => "small.en",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Model> {
        Model::ALL.into_iter().find(|m| m.slug() == slug)
    }

    pub fn file_name(self) -> String {
        format!("ggml-{}.bin", self.slug())
    }

    pub fn url(self) -> String {
        format!(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}",
            self.file_name()
        )
    }

    /// The file's size in bytes, from Hugging Face's file list.
    pub fn size(self) -> u64 {
        match self {
            Model::TinyEn => 77_704_715,
            Model::BaseEn => 147_964_211,
            Model::SmallEn => 487_614_201,
        }
    }

    /// The file's SHA-256, from Hugging Face's file list.
    pub fn sha256(self) -> &'static str {
        match self {
            Model::TinyEn => "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f",
            Model::BaseEn => "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
            Model::SmallEn => "c6138d6d58ecc8322097e0f987c32f1be8bb0a18532a3f88f734d1bbf9c41e5d",
        }
    }

    /// Where the model lives: `<data>/models/<file>`.
    pub fn path(self, data_dir: &Path) -> PathBuf {
        data_dir.join("models").join(self.file_name())
    }

    /// The model is downloaded and the right size. The checksum was checked when it landed.
    pub fn is_ready(self, data_dir: &Path) -> bool {
        std::fs::metadata(self.path(data_dir)).is_ok_and(|m| m.len() == self.size())
    }
}

/// One file to fetch and check.
#[derive(Clone, Debug)]
pub struct Download {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub dest: PathBuf,
}

impl Download {
    pub fn of(model: Model, data_dir: &Path) -> Self {
        Self {
            url: model.url(),
            size: model.size(),
            sha256: model.sha256().to_owned(),
            dest: model.path(data_dir),
        }
    }

    fn part(&self) -> PathBuf {
        let mut p = self.dest.clone().into_os_string();
        p.push(".part");
        PathBuf::from(p)
    }

    /// Fetches the file, calling `progress(done, total)` after each range, then checks its
    /// SHA-256 and moves it into place. A wrong checksum deletes the partial file.
    pub async fn run(
        &self,
        transport: &dyn HttpTransport,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<PathBuf, VoiceError> {
        if let Some(dir) = self.dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = self.part();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part)?;
        let mut done = file.metadata()?.len();
        if done > self.size {
            file.set_len(0)?;
            done = 0;
        }
        progress(done, self.size);
        while done < self.size {
            let last = (done + CHUNK).min(self.size) - 1;
            let req = HttpRequest {
                method: Method::Get,
                url: self.url.clone(),
                headers: vec![("Range".into(), format!("bytes={done}-{last}"))],
                body: None,
            };
            let resp = transport
                .send(req)
                .await
                .map_err(|e| VoiceError::Download(e.to_string()))?;
            let body = match resp.status {
                206 => resp.body,
                // A server that ignores Range sends the whole file: keep the part we lack.
                200 if resp.body.len() as u64 == self.size => {
                    resp.body[done as usize..=last as usize].to_vec()
                }
                s => return Err(VoiceError::Download(format!("the server answered {s}"))),
            };
            if body.is_empty() || body.len() as u64 > last - done + 1 {
                return Err(VoiceError::Download(format!(
                    "asked for {} bytes, got {}",
                    last - done + 1,
                    body.len()
                )));
            }
            file.write_all(&body)?;
            done += body.len() as u64;
            progress(done, self.size);
        }
        file.flush()?;
        drop(file);
        let got = sha256_of(&part)?;
        if !got.eq_ignore_ascii_case(&self.sha256) {
            let _ = std::fs::remove_file(&part);
            return Err(VoiceError::Checksum);
        }
        std::fs::rename(&part, &self.dest)?;
        Ok(self.dest.clone())
    }
}

/// Downloads `model` into `<data_dir>/models` on this thread, through pabrica's reqwest
/// transport with `proxy` (`network.proxy`; unset uses the environment and OS settings).
pub fn fetch_model(
    model: Model,
    data_dir: &Path,
    proxy: Option<String>,
    progress: impl FnMut(u64, u64),
) -> Result<PathBuf, VoiceError> {
    let opts = pabrica_integrations::TransportOptions {
        // One range per request, so this only has to cover 8 MB on a slow line.
        timeout: std::time::Duration::from_secs(120),
        proxy,
        ..Default::default()
    };
    let transport = pabrica_integrations::ReqwestTransport::new(&opts)
        .map_err(|e| VoiceError::Download(e.to_string()))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(Download::of(model, data_dir).run(&transport, progress))
}

/// The SHA-256 of a file, as lower-case hex.
pub fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use pabrica_integrations::{HttpError, HttpResponse};

    use super::*;

    /// Serves `data` with Range support and records each range asked for.
    struct Ranged {
        data: Vec<u8>,
        asked: Mutex<Vec<String>>,
        ignore_range: bool,
    }

    #[async_trait]
    impl HttpTransport for Ranged {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, HttpError> {
            let range = req.header("range").unwrap_or_default().to_owned();
            self.asked.lock().unwrap().push(range.clone());
            if self.ignore_range {
                return Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: self.data.clone(),
                });
            }
            let (a, b) = range.trim_start_matches("bytes=").split_once('-').unwrap();
            let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
            Ok(HttpResponse {
                status: 206,
                headers: Vec::new(),
                body: self.data[a..=b.min(self.data.len() - 1)].to_vec(),
            })
        }
    }

    fn blob(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn hex(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn job(dir: &Path, data: &[u8]) -> Download {
        Download {
            url: "https://example.test/m.bin".into(),
            size: data.len() as u64,
            sha256: hex(data),
            dest: dir.join("models").join("m.bin"),
        }
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn downloads_in_ranges_with_progress_and_checks_the_sum() {
        let dir = tempfile::tempdir().unwrap();
        let data = blob((CHUNK * 2 + 10) as usize);
        let t = Ranged {
            data: data.clone(),
            asked: Mutex::default(),
            ignore_range: false,
        };
        let d = job(dir.path(), &data);
        let mut seen = Vec::new();
        let path = block_on(d.run(&t, |done, total| seen.push((done, total)))).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), data);
        let total = data.len() as u64;
        assert_eq!(
            seen,
            [
                (0, total),
                (CHUNK, total),
                (CHUNK * 2, total),
                (total, total)
            ]
        );
        assert_eq!(
            t.asked.lock().unwrap()[2],
            format!("bytes={}-{}", CHUNK * 2, total - 1)
        );
        assert!(!d.part().exists());
    }

    #[test]
    fn a_cut_download_carries_on_from_its_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let data = blob(1000);
        let d = job(dir.path(), &data);
        std::fs::create_dir_all(d.dest.parent().unwrap()).unwrap();
        std::fs::write(d.part(), &data[..400]).unwrap();
        let t = Ranged {
            data: data.clone(),
            asked: Mutex::default(),
            ignore_range: false,
        };
        block_on(d.run(&t, |_, _| {})).unwrap();
        assert_eq!(*t.asked.lock().unwrap(), ["bytes=400-999"]);
        assert_eq!(std::fs::read(&d.dest).unwrap(), data);
    }

    #[test]
    fn a_server_ignoring_range_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let data = blob(500);
        let t = Ranged {
            data: data.clone(),
            asked: Mutex::default(),
            ignore_range: true,
        };
        let d = job(dir.path(), &data);
        block_on(d.run(&t, |_, _| {})).unwrap();
        assert_eq!(std::fs::read(&d.dest).unwrap(), data);
    }

    #[test]
    fn a_wrong_checksum_deletes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let data = blob(300);
        let mut d = job(dir.path(), &data);
        d.sha256 = "00".repeat(32);
        let t = Ranged {
            data,
            asked: Mutex::default(),
            ignore_range: false,
        };
        assert!(matches!(
            block_on(d.run(&t, |_, _| {})),
            Err(VoiceError::Checksum)
        ));
        assert!(!d.part().exists() && !d.dest.exists());
    }

    #[test]
    fn models_map_to_config_names_and_files() {
        assert_eq!(Model::from_slug("base.en"), Some(Model::BaseEn));
        assert_eq!(Model::from_slug("large"), None);
        assert_eq!(
            Model::SmallEn.url(),
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en.bin"
        );
        let dir = Path::new("data");
        assert_eq!(
            Model::TinyEn.path(dir),
            dir.join("models").join("ggml-tiny.en.bin")
        );
        assert!(!Model::TinyEn.is_ready(dir));
    }
}
