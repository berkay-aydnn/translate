//! Gerçek worker süreciyle motor testleri. Çeviri testleri kurulu en-tr/tr-en paketlerini yalnızca okur; yoksa atlanır.
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use translate::{
    engine::{Engine, OfflineEngine},
    packs::Pack,
};

const EXE: &str = env!("CARGO_BIN_EXE_translate-cli");

fn engine(idle: u64) -> Arc<Engine> {
    Engine::new(EXE.into(), idle)
}

fn pack_at(id: &str, dir: &Path, files: &[(&str, &str)]) -> Pack {
    let (from, to) = id.split_once('-').unwrap();
    Pack {
        id: id.into(),
        from: from.into(),
        to: to.into(),
        version: "1.0".into(),
        source: "custom".into(),
        dir: dir.into(),
        files: files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        config: Default::default(),
    }
}

fn installed(id: &str) -> Option<Pack> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".local/share/translate/packs").join(id);
    let meta: Option<Value> =
        fs::read_to_string(dir.join("pack.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let Some(meta) = meta else {
        eprintln!("ATLANDI: {id} paketi kurulu değil");
        return None;
    };
    let files: Vec<_> = meta["files"].as_object()?.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect();
    Some(pack_at(id, &dir, &files))
}

/// Testin kendi worker'ını süreç tablosunda ayırt edebilmesi için ayrı adla başlatılan motor.
struct Named {
    _dir: tempfile::TempDir,
    exe: PathBuf,
    engine: Arc<Engine>,
}

fn named(idle: u64) -> Named {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("worker");
    symlink(EXE, &exe).unwrap();
    Named { engine: Engine::new(exe.clone(), idle), _dir: dir, exe }
}

impl Named {
    fn pids(&self) -> Vec<i32> {
        let want = self.exe.to_str().unwrap().as_bytes();
        let entries = fs::read_dir("/proc").unwrap().flatten();
        entries
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .filter(|pid| fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.starts_with(want)))
            .collect()
    }
}

/// Süreçlerden birinin tabloda hâlâ izi var mı (çalışıyor ya da zombi)?
fn any_left(pids: &[i32]) -> bool {
    pids.iter().any(|pid| Path::new(&format!("/proc/{pid}")).exists())
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "beklenen olmadı: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn worker_exits_when_stdin_closes() {
    let mut child = Command::new(EXE).arg("engine-worker").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"{}\n").unwrap();
    let mut status = None;
    wait_for("worker kapanır", || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().code(), Some(0));
}

#[test]
fn broken_files_fail_the_request_but_not_the_process() {
    let dir = tempfile::tempdir().unwrap();
    for (name, data) in [("bos", &b""[..]), ("cop", &[0xff; 4096][..]), ("m.bin.gz", b"gz degil")] {
        fs::write(dir.path().join(name), data).unwrap();
    }
    let n = named(0);
    for (model, vocab) in [("bos", "bos"), ("cop", "cop"), ("m.bin.gz", "cop"), ("yok", "yok")] {
        let pack = pack_at("en-tr", dir.path(), &[("model", model), ("vocab", vocab)]);
        let err = n.engine.translate(&[pack], "x").unwrap_err();
        assert_eq!((err.status, err.code.as_str()), (500, "engine_error"));
        assert!(!err.message.contains("beklenmedik şekilde kapandı"), "{model}: {}", err.message);
    }
    assert!(n.engine.loaded_models().is_empty());
    assert_eq!(n.pids().len(), 1);
}

#[test]
fn library_panic_while_loading_is_contained() {
    let Some(pack) = installed("en-tr") else { return };
    let dir = tempfile::tempdir().unwrap();
    // Kesik model ve geçersiz sözlük: kütüphane ya hata döner ya panic'ler; ikisi de yalnız isteği düşürmeli.
    let model = fs::read(pack.dir.join(&pack.files["model"])).unwrap();
    fs::write(dir.path().join("kesik.bin"), &model[..model.len() / 2]).unwrap();
    let vocab = fs::read(pack.dir.join(&pack.files["vocab"])).unwrap();
    fs::write(dir.path().join("bozuk.spm"), &vocab[..vocab.len() / 300]).unwrap();
    symlink(pack.dir.join(&pack.files["model"]), dir.path().join("m.bin")).unwrap();
    symlink(pack.dir.join(&pack.files["vocab"]), dir.path().join("v.spm")).unwrap();
    let n = named(0);
    let bad = |m, v| pack_at("en-tr", dir.path(), &[("model", m), ("vocab", v)]);
    assert_eq!(n.engine.translate(&[bad("kesik.bin", "v.spm")], "x").unwrap_err().code, "engine_error");
    // Sözlüğü kırpılmış model çöp üretebilir ama süreç ayakta kalmalı.
    let _ = n.engine.translate(&[bad("m.bin", "bozuk.spm")], "The weather is nice today.");
    n.engine.forget("en-tr");
    assert_eq!(n.engine.translate(&[pack], "Hello.").unwrap(), "Merhaba.");
    assert_eq!(n.pids().len(), 1);
}

#[test]
fn lifecycle_with_the_real_worker() {
    let Some(en_tr) = installed("en-tr") else { return };
    let n = named(1);
    assert!(n.pids().is_empty() && !n.engine.is_loaded());
    let first = n.engine.translate(std::slice::from_ref(&en_tr), "The weather is nice today.").unwrap();
    let old = n.pids();
    assert_eq!((old.len(), n.engine.loaded_models()), (1, vec!["en-tr".to_string()]));
    wait_for("boşta kapanma", || !n.engine.is_loaded() && !any_left(&old));

    n.engine.set_idle_seconds(0);
    assert_eq!(n.engine.translate(std::slice::from_ref(&en_tr), "The weather is nice today.").unwrap(), first);
    let old = n.pids();
    n.engine.forget("en-tr");
    assert!(n.engine.is_loaded() && n.engine.loaded_models().is_empty());

    Command::new("kill").args(["-9", &old[0].to_string()]).status().unwrap();
    wait_for("çökme fark edilir", || !n.engine.is_loaded() && !any_left(&old));
    assert_eq!(n.engine.translate(std::slice::from_ref(&en_tr), "The weather is nice today.").unwrap(), first);
    let old = n.pids();
    n.engine.unload();
    assert!(!any_left(&old) && !n.engine.is_loaded());
}

#[test]
fn crash_in_the_middle_of_a_long_translation() {
    let Some(en_tr) = installed("en-tr") else { return };
    let n = named(0);
    let text = "The quick brown fox jumps over the lazy dog near the river. ".repeat(400);
    let job = {
        let (engine, pack) = (n.engine.clone(), en_tr.clone());
        std::thread::spawn(move || engine.translate(&[pack], &text))
    };
    wait_for("çeviri sürüyor", || !n.engine.loaded_models().is_empty());
    let old = n.pids();
    Command::new("kill").args(["-9", &old[0].to_string()]).status().unwrap();
    assert_eq!(job.join().unwrap().unwrap_err().code, "engine_error");
    wait_for("zombi kalmaz", || !any_left(&old));
    assert_eq!(n.engine.translate(&[en_tr], "Hello.").unwrap(), "Merhaba.");
}

#[test]
fn whitespace_and_line_structure_match_wasm() {
    let Some(en_tr) = installed("en-tr") else { return };
    let e = engine(0);
    let t = |s: &str| e.translate(std::slice::from_ref(&en_tr), s).unwrap();
    for (src, want) in [
        ("", ""),
        ("   ", ""),
        ("\n", ""),
        ("  \n  ", ""),
        (" hello ", " merhaba "),
        ("  Hello.  World.  ", "  Merhaba.  Dünya.  "),
        ("Hello.\tWorld.", "Merhaba.\tDünya."),
        ("Hello.   \n\n   World.", "Merhaba.   \n\n   Dünya."),
        ("\n\nHello.\r\n\r\nWorld.\r\n", "\n\nMerhaba.\r\n\r\nDünya.\r\n"),
    ] {
        assert_eq!(t(src), want, "{src:?}");
    }
    // Çevrilecek harf/rakam içermeyen parçalar aynen kalır; boş model yanıtı metinden parça düşürmez.
    assert_eq!(t("👨‍👩‍👧‍👦"), "👨‍👩‍👧‍👦");
    assert_eq!(t("=====\n\n---"), "=====\n\n---");
    assert_eq!(t("HEAD"), "HEAD");
    let out = t("Great job! 👍");
    assert!(out.contains('👍') && !out.contains("<0x"), "{out}");
    assert!(t("a <0x41> b").contains("<0x41>"));
}

#[test]
fn pathological_inputs_finish() {
    let Some(en_tr) = installed("en-tr") else { return };
    let e = engine(0);
    // Hata ayıklama derlemesi ~25 kat yavaş; tam boy yalnızca --release ile denenir.
    let n = if cfg!(debug_assertions) { 600 } else { 20_000 };
    let words = "this sentence never ends and it has no punctuation at all ".repeat(400);
    let run: String = words.chars().filter(|c| !c.is_whitespace()).take(n).collect();
    let cases = [
        ("uzun metin", "The server returned an error. Please try again later.\n".repeat(400)),
        ("noktasız", words),
        ("boşluksuz", run),
        ("tek harf", "a".repeat(n)),
        ("emoji", "👍🎉".repeat(n / 2)),
        ("harfli emoji", "a👍🎉".repeat(n / 3)),
        ("CJK", "漢字仮名".repeat(n / 4)),
        ("birleşen işaretler", "e\u{301}\u{302}".repeat(n / 3)),
        ("boşluk", " \n\t".repeat(n / 3)),
        ("kontrol", "\0\u{1}\u{feff}\u{202e}x ".repeat(n / 30)),
    ];
    for (name, text) in cases {
        let text: String = text.chars().take(n).collect();
        let start = Instant::now();
        let out = e.translate(std::slice::from_ref(&en_tr), &text).unwrap();
        eprintln!("{name}: {} karakter → {} karakter, {:?}", n, out.chars().count(), start.elapsed());
        assert_eq!(out.is_empty(), text.trim().is_empty(), "{name}");
    }
}

#[test]
fn gz_files_and_split_vocab_fields_give_the_same_output() {
    let Some(pack) = installed("en-tr") else { return };
    let dir = tempfile::tempdir().unwrap();
    for (kind, name) in [("model", "model.alphas.bin.gz"), ("vocab", "vocab.spm.gz")] {
        let data = fs::read(pack.dir.join(&pack.files[kind])).unwrap();
        let file = fs::File::create(dir.path().join(name)).unwrap();
        let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        gz.write_all(&data).unwrap();
        gz.finish().unwrap();
    }
    let vocab = pack.dir.join(&pack.files["vocab"]);
    let files = [("model", "model.alphas.bin.gz"), ("srcvocab", "vocab.spm.gz"), ("trgvocab", vocab.to_str().unwrap())];
    let gz = pack_at("en-tr", dir.path(), &files);
    let text = "I'm not sure whether I should accept the offer.";
    let want = engine(0).translate(&[pack], text).unwrap();
    assert_eq!(engine(0).translate(&[gz], text).unwrap(), want);
}

#[test]
fn pivot_is_the_composition_of_both_models() {
    let (Some(tr_en), Some(en_tr)) = (installed("tr-en"), installed("en-tr")) else { return };
    let e = engine(0);
    let text = "Bugün hava çok güzel.\n\nYarın yağmur yağacak.";
    let pivot = e.translate(&[tr_en.clone(), en_tr.clone()], text).unwrap();
    assert_eq!(e.loaded_models(), ["tr-en", "en-tr"]);
    let mid = e.translate(&[tr_en], text).unwrap();
    assert_eq!(e.translate(&[en_tr], &mid).unwrap(), pivot);
    assert_eq!(pivot.matches("\n\n").count(), 1);
}

fn ngrams(s: &str, n: usize) -> HashMap<Vec<char>, usize> {
    let chars: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    let mut out = HashMap::new();
    for w in chars.windows(n) {
        *out.entry(w.to_vec()).or_default() += 1;
    }
    out
}

/// chrF2 (1–6 karakterlik n-gramlar).
fn chrf(hyp: &str, reference: &str) -> f64 {
    let (mut p, mut r, mut orders) = (0.0, 0.0, 0.0);
    for n in 1..=6 {
        let (a, b) = (ngrams(hyp, n), ngrams(reference, n));
        if a.is_empty() || b.is_empty() {
            continue;
        }
        let hit: usize = a.iter().map(|(k, v)| (*v).min(b.get(k).copied().unwrap_or(0))).sum();
        p += hit as f64 / a.values().sum::<usize>() as f64;
        r += hit as f64 / b.values().sum::<usize>() as f64;
        orders += 1.0;
    }
    if p + r == 0.0 {
        return 0.0;
    }
    let (p, r) = (p / orders, r / orders);
    5.0 * p * r / (4.0 * p + r)
}

/// Küme iki dilde satır satır paralel: kalite, insan çevirisine göre WASM'ın gerisine düşmemeli.
#[test]
fn quality_is_not_worse_than_wasm() {
    let (Some(en_tr), Some(tr_en)) = (installed("en-tr"), installed("tr-en")) else { return };
    let rows: Vec<Value> =
        include_str!("data/corpus.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let text = |i: usize, key: &str| rows[i][key].as_str().unwrap().to_string();
    let half = rows.len() / 2;
    let e = engine(0);
    for (lang, pack, from, reference) in [("en", en_tr, 0, half), ("tr", tr_en, half, 0)] {
        let (mut ours, mut wasm, mut agree, mut same) = (0.0, 0.0, 0.0, 0);
        let start = Instant::now();
        for i in 0..half {
            let (src, want, old) = (text(from + i, "text"), text(reference + i, "text"), text(from + i, "wasm"));
            assert_eq!(rows[from + i]["lang"], lang);
            let out = e.translate(std::slice::from_ref(&pack), &src).unwrap();
            assert_eq!(out.matches('\n').count(), src.matches('\n').count(), "satır yapısı: {src:?}");
            ours += chrf(&out, &want);
            wasm += chrf(&old, &want);
            agree += chrf(&out, &old);
            same += usize::from(out == old);
        }
        let n = half as f64;
        let (ours, wasm, agree) = (ours / n, wasm / n, agree / n);
        eprintln!("{}: referansa chrF rust {ours:.4} wasm {wasm:.4}; wasm'a chrF {agree:.4}, birebir {same}/{half}; {:?}", pack.id, start.elapsed());
        assert!(ours >= wasm - 0.005, "{}: {ours:.4} < {wasm:.4}", pack.id);
        assert!(agree >= 0.85, "{}: wasm'a benzerlik {agree:.4}", pack.id);
    }
}
