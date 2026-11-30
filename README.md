# Çeviri — arka planda çalışan masaüstü çeviri aracı

Bir metni seçin, kısayola basın (varsayılan **Alt+Q**). Çeviri, imlecin yanında açılan küçük bir popup'ta görünür.
Mozilla'nın Firefox'ta kullandığı yerel modellerle çevrimdışı çalışır. İsterseniz kendi **DeepL** ya da **Google Cloud**
API anahtarınızı girerek çevrimiçi çeviriyi de açabilirsiniz. Anahtar yoksa hiçbir metin internete gönderilmez.

- **Arka planda çalışır.** Daemon systemd kullanıcı servisi olarak oturumla birlikte başlar. Arayüz kapalıyken de kısayol çalışır.
- **Çevrimiçi ve çevrimdışı.** Anahtar varsa `auto` modda önce sağlayıcı denenir; ağ ya da sunucu hatasında yerel modele geçilir
  ve 30 sn boyunca ağ beklenmeden yerelden devam edilir.
- **Hafif.** Rust ile yazılmıştır, Node.js gerektirmez. Ölçülen bellek: daemon 7-13 MB; iki model yüklü çeviri süreci ~91 MB.
  Yerel model yalnızca gerektiğinde ayrı bir süreçte yüklenir ve 1 dk kullanılmazsa süreç kapatılıp bellek geri verilir.
  Popup yalnızca açıkken çalışır.
- **Dil paketleri.** Mozilla kataloğundaki dil çiftlerinden istediğiniz kurulabilir, kendi modelinizi de ekleyebilirsiniz.
- **Eklentiler.** Sistem tepsisi ve ekrandan çeviri (OCR) isteğe bağlıdır. Varsayılan olarak kapalıdır ve kapalıyken hiç çalışmaz.
- **Sözlük modu bu sürümde kullanılamıyor.** Desteklenen çevrimiçi sağlayıcılar sözlük verisi sunmuyor.

## Mimari

```
 kısayol ─► translate-cli popup ─► translate_app --popup (Flutter)
                     │                      │ HTTP (127.0.0.1)
                     ▼                      ▼
              ┌──────────── daemon (translate-cli daemon, Rust) ────────────┐
              │ seçili metin (wl-paste/xclip) · önbellek · geçmiş           │
              │ DeepL / Google Cloud ──hata──► engine-worker (alt süreç,    │
              │ (kendi anahtarınız)            fxtranslate + Bergamot model)│
              │ plugins.json ─► tray süreci · ocr-cli süreci                │
              └─────────────────────────────────────────────────────────────┘
```

Daemon, CLI, çeviri süreci, tepsi ve OCR aynı `translate-cli` ikilisinin alt komutlarıdır.

| Dizin | İçerik |
|---|---|
| `rust/` | Daemon ve `translate-cli` |
| `app/` | Flutter arayüzü: popup + ana pencere (ayarlar, paketler, eklentiler, geçmiş) |
| `packaging/` | RPM, DEB ve AppImage üretimi |
| `scripts/` | Kaynak koddan kurulum/kaldırma betikleri |
| `docs/API.md` | Daemon HTTP API'si (tüm istemciler bunu kullanır) |
| `plugins/` | Eklenti belgeleri; içindeki JavaScript kodu eski sürümden kalmadır |
| `daemon/` | Eski Node.js sürümü; yalnız uyumluluk testlerinde karşılaştırma için durur |

## Gereksinimler

- Linux `x86_64`.
- Çevrimdışı çeviri için **AVX2** destekli işlemci. AVX2 yoksa daemon çevrimdışı çeviri isteğine anlaşılır bir hata döner
  (çökmez); anahtarınızla çevrimiçi çeviri kullanılabilir.
- `wl-clipboard` (Wayland) ya da `xclip`/`xsel` (X11), `libnotify`.

## Kurulum (Linux)

### Paketle (RPM / DEB)

```bash
sudo dnf install ./translate-*.rpm            # ya da: sudo apt install ./translate_*_amd64.deb
translate-cli setup                           # sudo OLMADAN, kendi kullanıcınızla
translate-cli packs install en-tr tr-en       # ya da uygulamayı açıp paket kurun
```

### AppImage

```bash
chmod +x Translate-*-x86_64.AppImage
./Translate-*-x86_64.AppImage setup           # servis ve kısayol AppImage'ın o anki yolunu kullanır
```

AppImage'ı taşırsanız ya da yeni sürüm indirirseniz `setup` komutunu yeniden çalıştırın.

### Kaynak koddan

Rust araç zinciri (`cargo`) gerekir. Arayüz için ayrıca Flutter ve Linux masaüstü araçları (`clang cmake ninja-build gtk3-devel`).

```bash
git clone https://github.com/berkay-aydnn/translate.git && cd translate
(cd app && flutter build linux --release)   # isteğe bağlı: popup arayüzü
./scripts/install-linux.sh                   # --shortcut Ctrl+Alt+Y ile kısayolu değiştirebilirsiniz
```

Betik derler, `translate-cli`'ı `~/.local/lib/translate/` altına koyup `~/.local/bin/translate-cli` bağlantısını oluşturur,
varsa arayüzü `~/.local/share/translate/app/` altına kopyalar ve `translate-cli setup` çalıştırır.
Kaldırmak için `./scripts/uninstall-linux.sh` (`PURGE=1` ile ayarlar, geçmiş ve paketler de silinir).

### `translate-cli setup`

```bash
translate-cli setup [--shortcut Alt+Q] [--no-service] [--no-shortcut] [--dry-run]
translate-cli setup --remove
```

1. `translate.service` systemd kullanıcı servisini etkinleştirip başlatır. Paketli kurulumda
   `/usr/lib/systemd/user/translate.service` kullanılır; diğerlerinde `~/.config/systemd/user/` altına yazılır.
2. Kısayolu atar (KDE Plasma ya da GNOME; diğer masaüstlerinde çalıştırılacak komutu yazar).
3. KDE'de popup'ı imlecin altında ve her zaman üstte açan KWin kuralını ekler; diğer kurallar korunur.

Komut tekrar tekrar çalıştırılabilir. `--dry-run` hiçbir şey yazmaz. Değiştirilen KDE dosyaları `*.translate-yedek`
adıyla, değiştirilen GNOME değerleri `~/.config/translate/gnome-kisayol.translate-yedek` dosyasında saklanır.
Dil paketi kurmaz. `--remove` servisi ve kısayolu kaldırır; ayarlar, paketler ve geçmiş korunur.

**Eski Node.js kurulumundan geçiş:** `setup`, yeni sürümü gölgeleyen eski dosyaları (`translate.service`,
`~/.local/bin/translate-cli` ve bunları kullanan başlatıcılar) silmeden `.node-yedek` adıyla taşır ve ne yaptığını yazar.
`setup --remove` bunları geri koyar; bu durumda kısayol ve KWin kuralı eski kurulum için korunur.

> **Wayland notu:** Wayland'de uygulamalar pencerelerini kendileri konumlandıramaz. Popup'ın imlecin yanında açılmasını
> KDE'de `setup`'ın eklediği KWin kuralı sağlar. GNOME'da popup ekranın ortasında açılır.

## Kullanım

```bash
translate-cli "Hello world"                 # → Merhaba dünya
translate-cli --to de "Günaydın"            # hedef dil
echo "metin" | translate-cli                # stdin
translate-cli --engine offline "Hello"      # yalnız yerel model
translate-cli popup                         # kısayolun çalıştırdığı komut
translate-cli open                          # ana pencere
translate-cli status | stop | history
translate-cli config                        # ayarları göster
translate-cli config set targetLanguage de
translate-cli config set onlineProvider deepl
translate-cli config set deeplApiKey <anahtar>     # ya da arayüzdeki ayarlar sayfası
```

Kaynak metin zaten hedef dildeyse otomatik olarak alternatif dile çevrilir: Türkçe bir metin seçerseniz İngilizcesi gelir.

## Ayarlar — `~/.config/translate/config.json`

| Anahtar | Varsayılan | Açıklama |
|---|---|---|
| `targetLanguage` | `tr` | Hedef dil |
| `alternateLanguage` | `en` | Metin zaten hedef dildeyse çevrilecek dil |
| `engine` | `auto` | `auto` (çevrimiçi, olmazsa yerel) · `online` · `offline` |
| `onlineProvider` | `google` | `google` (Google Cloud, `googleApiKey` gerekir) · `deepl` (`deeplApiKey` gerekir) |
| `deeplApiKey` | | DeepL API anahtarı |
| `googleApiKey` | | Google Cloud Translation (Basic v2) API anahtarı; projede API ve faturalandırma açık olmalı |
| `onlineTimeoutMs` | `3500` | Bu süre aşılırsa yerel modele geçilir |
| `onlineRetryAfterSeconds` | `30` | Ağ hatasından sonra çevrimiçinin yeniden deneneceği süre |
| `offlineIdleUnloadSeconds` | `60` | Yerel model bu süre kullanılmazsa bellekten atılır (0 = hiç) |
| `historyLimit` | `100` | Geçmişte tutulacak çeviri sayısı (0 = kapalı) |
| `port` | `47321` | Daemon portu (yalnız 127.0.0.1) |
| `popupCommand` | | Popup binary'si (boşsa kurulu konum kullanılır) |

Seçili sağlayıcının anahtarı boşsa `auto` mod yalnız yerel modeli kullanır; `online` mod `no_api_key` hatası verir.
Anahtarlar yalnız sizin okuyabildiğiniz (`0600`) `config.json` dosyasında durur. Ücret ve kota koşulları sağlayıcınıza aittir.

Ayarlar arayüzden, `translate-cli config set` ile ya da dosyayı düzenleyerek değiştirilebilir. Dosyayı elle değiştirdiyseniz
daemon'u yeniden başlatın: `systemctl --user restart translate`.

## Dil paketleri

Çevrimdışı çeviri, Mozilla'nın Firefox Translations için eğittiği [Bergamot](https://browser.mt/) modelleriyle yapılır.
Her yön ayrı bir pakettir (`en-tr` ve `tr-en` gibi) ve paket başına ~20-40 MB yer kaplar.

```bash
translate-cli packs                    # kurulu paketler
translate-cli packs available          # Mozilla kataloğu
translate-cli packs available de       # filtrele
translate-cli packs install en-de de-en
translate-cli packs remove en-de
```

Doğrudan paket yoksa İngilizce üzerinden iki aşamalı çeviri yapılır. Örneğin `de-en` ve `en-tr` kuruluysa Almanca → Türkçe çevrilebilir.

Kurulu paketlerin kaydı `~/.config/translate/packs.json` dosyasında, dosyaları `~/.local/share/translate/packs/<from>-<to>/` altındadır.

### Kendi paketinizi eklemek

Marian/Bergamot uyumlu (intgemm8) bir modeli şöyle ekleyebilirsiniz:

1. `~/.local/share/translate/packs/` altında bir klasör açın, örneğin `en-xx/`.
2. Model dosyalarını bu klasöre koyun. Dosyalar düz ya da `.gz` sıkıştırılmış olabilir.
3. Aynı klasöre aşağıdaki gibi bir `pack.json` ekleyin ve daemon'u yeniden başlatın.

Daemon klasörü kendisi bulur ve `packs.json`'a ekler.

```json
{
  "from": "en",
  "to": "xx",
  "version": "1.0",
  "files": {
    "model": "model.enxx.intgemm.alphas.bin",
    "lex": "lex.50.50.enxx.s2t.bin",
    "vocab": "vocab.enxx.spm"
  },
  "config": {}
}
```

Ayrı kaynak ve hedef sözlüğü olan modellerde `vocab` yerine `srcvocab` ve `trgvocab` kullanılır. `config` alanı isteğe bağlıdır,
Marian seçeneklerini ezmek için kullanılır (ör. `"gemm-precision": "int8shiftAll"`). Paket başka bir yerdeyse `packs.json`'a
`{"id":"en-xx","dir":"/mutlak/yol","source":"custom"}` girdisini ekleyebilirsiniz. Bu durumda paket kaldırılırken
dosyalar silinmez, yalnızca kaydı kaldırılır.

## Eklentiler — `~/.config/translate/plugins.json`

İsteğe bağlı özellikler tek bir dosyadan açılıp kapatılır. Hepsi **varsayılan olarak kapalıdır** ve kapalıyken
süreçleri başlatılmaz. Arayüzdeki *Eklentiler* sekmesinden ya da dosyayı düzenleyerek değiştirebilirsiniz.
Daemon dosya değişikliğini kendisi algılar, yeniden başlatmaya gerek yoktur.

```json
{
  "dictionary": { "enabled": false },
  "tray":       { "enabled": false },
  "ocr":        { "enabled": false, "languages": "eng+tur" }
}
```

| Eklenti | Ne yapar | Kaynak kullanımı |
|---|---|---|
| `dictionary` | **Bu sürümde kullanılamıyor**: çevrimiçi sağlayıcılar sözlük verisi sunmuyor. Ayar uyumluluk için durur. | — |
| `tray` | Sistem tepsisinde simge gösterir: seçimi çevir, pencereyi aç, motor seçimi ([ayrıntı](plugins/tray/README.md)) | Açıkken ayrı küçük bir süreç |
| `ocr` | Ekranın seçilen bölgesindeki yazıyı tanıyıp çevirir; `tesseract` gerekir ([ayrıntı](plugins/ocr/README.md)) | Yalnızca kullanıldığı anda |

## Windows ve macOS

Bu sürüm yalnız Linux'u destekler. Flutter projesinde `windows/` ve `macos/` hedefleri hazırdır; daemon tarafı henüz yoktur.

## Geliştirme

```bash
cd rust && cargo test
TRANSLATE_APP_HOME=/tmp/tr TRANSLATE_APP_PORT=47399 \
  cargo run --release -- daemon                         # gerçek ayarlara dokunmadan çalıştır
cargo build --release && cd .. && node rust/tests/compat.mjs   # eski sürümle karşılaştırma (yalnız bu test Node ister)
```

HTTP API'nin tamamı [`docs/API.md`](docs/API.md) dosyasındadır. Paket üretimi için [`packaging/README.md`](packaging/README.md).

## Lisanslar ve notlar

- Bu proje: [MIT](LICENSE).
- Çevrimdışı motor `fxtranslate`: MPL-2.0. Paketler lisans metnini, kaynak adresini, Rust bağımlılıklarının lisans listesini
  ve Flutter `NOTICES` dosyasını içerir.
- `daemon/vendor/bergamot/` (yalnız eski sürüm): [bergamot-translator](https://github.com/browsermt/bergamot-translator), MPL-2.0.
- Çeviri modelleri Mozilla tarafından yayımlanır ve kurulum sırasında Mozilla'nın sunucusundan indirilir. Depoya ve paketlere dahil değildir.
  Lisans koşulları için [mozilla/firefox-translations-models](https://github.com/mozilla/firefox-translations-models) deposuna bakın.
- Önceki sürümdeki anahtarsız (resmî olmayan) Google Translate uç noktası kaldırılmıştır. Çevrimiçi çeviri yalnız resmî
  DeepL ya da Google Cloud API'si ve kendi anahtarınızla yapılır; seçili metin o sağlayıcıya gönderilir.
