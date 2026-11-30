use crate::error::Result;
use serde::Serialize;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io, path::Path, time::SystemTime};

/// Dosya yoksa ya da JSON bozuksa `None`; bozuk dosya `.broken-<ms>` olarak yedeklenir.
pub fn read_json(file: &Path) -> Result<Option<Value>> {
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    match serde_json::from_str(&text) {
        Ok(v) => Ok(Some(v)),
        Err(_) => {
            let ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
            let backup = format!("{}.broken-{ms}", file.display());
            let _ = fs::rename(file, &backup);
            eprintln!("[uyarı] {} okunamadı (geçersiz JSON). Yedek: {backup}", file.display());
            Ok(None)
        }
    }
}

/// Önce geçici dosyaya yazıp yeniden adlandırır; yarım dosya kalmaz.
pub fn write_json_atomic(file: &Path, data: &impl Serialize) -> Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(data).map_err(io::Error::from)?;
    let tmp = format!("{}.{}.{}.tmp", file.display(), std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    fs::write(&tmp, text + "\n")?;
    fs::rename(&tmp, file)?;
    Ok(())
}
