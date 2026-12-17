//! Model files (downloaded on first run into the local data dir).
use crate::util;
use anyhow::{anyhow, Context, Result};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Model {
    KeyNet,
    DeepRhythm,
    MaestQuant,
    MaestFull,
    MaestConfig,
}

pub const KEYNET_URL: &str = "https://raw.githubusercontent.com/fdrv161/openkeyscan-reaper/main/models/keynet.onnx";
pub const DEEPRHYTHM_URL: &str = "https://raw.githubusercontent.com/fdrv161/openkeyscan-reaper/main/models/deeprhythm.onnx";
const MAEST_BASE: &str = "https://huggingface.co/Xenova/discogs-maest-30s-pw-73e-ts/resolve/main/";

impl Model {
    pub fn file(self) -> &'static str {
        match self {
            Model::KeyNet => "keynet.onnx",
            Model::DeepRhythm => "deeprhythm.onnx",
            Model::MaestQuant => "maest_model_quantized.onnx",
            Model::MaestFull => "maest_model.onnx",
            Model::MaestConfig => "maest_config.json",
        }
    }
    pub fn url(self) -> String {
        match self {
            Model::KeyNet => KEYNET_URL.into(),
            Model::DeepRhythm => DEEPRHYTHM_URL.into(),
            Model::MaestQuant => format!("{MAEST_BASE}onnx/model_quantized.onnx"),
            Model::MaestFull => format!("{MAEST_BASE}onnx/model.onnx"),
            Model::MaestConfig => format!("{MAEST_BASE}config.json"),
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Model::KeyNet => "OpenKeyScan KeyNet (τονικότητα)",
            Model::DeepRhythm => "DeepRhythm (τέμπο)",
            Model::MaestQuant => "MAEST (είδος · συμπιεσμένο)",
            Model::MaestFull => "MAEST (είδος · πλήρες)",
            Model::MaestConfig => "MAEST ετικέτες (config.json)",
        }
    }
    /// Smallest plausible size: protects against HTML error pages saved as models.
    pub fn min_size(self) -> u64 {
        match self {
            Model::MaestConfig => 5_000,
            _ => 500_000,
        }
    }
    pub fn path(self) -> PathBuf {
        util::models_dir().join(self.file())
    }
    pub fn present(self) -> bool {
        std::fs::metadata(self.path()).map(|m| m.len() >= self.min_size()).unwrap_or(false)
    }
}

/// Models needed for the chosen engines.
pub fn needed(maest: bool, full: bool, key: bool, tempo: bool) -> Vec<Model> {
    let mut v = vec![];
    if key {
        v.push(Model::KeyNet);
    }
    if tempo {
        v.push(Model::DeepRhythm);
    }
    if maest {
        v.push(Model::MaestConfig);
        v.push(if full { Model::MaestFull } else { Model::MaestQuant });
    }
    v
}

pub fn missing(list: &[Model]) -> Vec<Model> {
    list.iter().copied().filter(|m| !m.present()).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Waiting,
    Downloading,
    Done,
    Failed(String),
}

#[derive(Default)]
pub struct Shared {
    pub state: Mutex<Vec<(Model, State)>>,
    pub got: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    pub finished: AtomicBool,
}

pub type Handle = Arc<Shared>;

/// Starts downloading `list` one after another in a background thread.
pub fn start_download(list: Vec<Model>, ctx: eframe::egui::Context) -> Handle {
    let h: Handle = Arc::new(Shared::default());
    *h.state.lock().unwrap() = list.iter().map(|m| (*m, State::Waiting)).collect();
    let h2 = h.clone();
    std::thread::spawn(move || {
        for (i, m) in list.iter().enumerate() {
            if h2.cancel.load(Ordering::Relaxed) {
                break;
            }
            h2.state.lock().unwrap()[i].1 = State::Downloading;
            h2.got.store(0, Ordering::Relaxed);
            h2.total.store(0, Ordering::Relaxed);
            ctx.request_repaint();
            let r = download(*m, &h2, &ctx);
            h2.state.lock().unwrap()[i].1 = match r {
                Ok(()) => State::Done,
                Err(e) => State::Failed(format!("{e:#}")),
            };
            ctx.request_repaint();
        }
        h2.finished.store(true, Ordering::Relaxed);
        ctx.request_repaint();
    });
    h
}

fn download(m: Model, h: &Shared, ctx: &eframe::egui::Context) -> Result<()> {
    if m.present() {
        return Ok(());
    }
    let dest = m.path();
    let part = dest.with_extension("part");
    let agent = ureq::AgentBuilder::new().timeout_connect(std::time::Duration::from_secs(20)).timeout_read(std::time::Duration::from_secs(60)).user_agent("MusicLibraryTideUp/1.0").build();
    let resp = agent.get(&m.url()).call().map_err(|e| anyhow!("{}: {e}", m.url()))?;
    let total: u64 = resp.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(0);
    h.total.store(total, Ordering::Relaxed);
    let mut rd = resp.into_reader();
    let mut f = std::fs::File::create(&part).with_context(|| format!("δεν γράφεται {}", part.display()))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    let mut last = std::time::Instant::now();
    loop {
        if h.cancel.load(Ordering::Relaxed) {
            drop(f);
            let _ = std::fs::remove_file(&part);
            return Err(anyhow!("ακυρώθηκε"));
        }
        let n = rd.read(&mut buf).context("διακοπή λήψης")?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])?;
        got += n as u64;
        h.got.store(got, Ordering::Relaxed);
        if last.elapsed().as_millis() > 150 {
            last = std::time::Instant::now();
            ctx.request_repaint();
        }
    }
    f.sync_all()?;
    drop(f);
    if got < m.min_size() || (total > 0 && got != total) {
        let _ = std::fs::remove_file(&part);
        return Err(anyhow!("ελλιπής λήψη ({got} bytes)"));
    }
    if m == Model::MaestConfig {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&part)?).map_err(|_| anyhow!("το config.json δεν είναι έγκυρο"))?;
        if v.get("id2label").is_none() {
            let _ = std::fs::remove_file(&part);
            return Err(anyhow!("το config.json δεν έχει id2label"));
        }
    } else {
        let mut head = [0u8; 2];
        std::fs::File::open(&part)?.read_exact(&mut head)?;
        if head[0] == b'<' || head[0] == b'{' {
            let _ = std::fs::remove_file(&part);
            return Err(anyhow!("ελήφθη σελίδα σφάλματος αντί για μοντέλο"));
        }
    }
    std::fs::rename(&part, &dest)?;
    Ok(())
}
