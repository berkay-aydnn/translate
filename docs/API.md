# Daemon HTTP API (v1)

Daemon yalnızca `http://127.0.0.1:<port>/v1` adresinde dinler. Varsayılan port **47321** (`config.json` → `port`).
İstemciler (Flutter arayüzü, tepsi eklentisi, CLI) yalnızca bu API'yi kullanır; veritabanı yoktur.

- Gövdeler JSON'dur (`Content-Type: application/json`).
- `Origin` başlığı olan istekler (tarayıcılar), `Sec-Fetch-Site` değeri `none` ya da `same-origin` olmayan istekler ve
  `127.0.0.1:<port>` / `localhost:<port>` / `[::1]:<port>` dışındaki `Host` başlıkları **403** `forbidden` alır.
- Hata yanıtı her zaman: `{ "error": { "code": "<makine kodu>", "message": "<Türkçe açıklama>" } }`

## Sınırlar

| Sınır | Aşılınca |
|---|---|
| 64 eşzamanlı bağlantı (olay akışları dahil) | **503** `busy` |
| 32 eşzamanlı `GET /events` (SSE) akışı | **503** `busy` |
| İstek gövdesi 1 MiB | **413** `too_large` |
| Başlıklar 16 KiB ya da 100 adet | **431** `headers_too_large` |
| Başlıklar 10 sn, gövde 30 sn içinde gelmeli | **408** `timeout` |
| Çevrilecek metin 20.000 karakter | **400** `too_long` |

`busy` geçicidir; istemci kısa süre sonra yeniden denemelidir.

## Dosyalar (Linux)

| Dosya | İçerik |
|---|---|
| `~/.config/translate/config.json` | Genel ayarlar (aşağıdaki `GET /config`); API anahtarları içerdiği için `0600` |
| `~/.config/translate/plugins.json` | Eklentilerin açma/kapama kaynağı |
| `~/.config/translate/shortcuts.json` | Hangi kısayolların daha önce atandığı (`setup` silinen kısayolu geri getirmesin); tuşlar masaüstünde durur |
| `~/.config/translate/packs.json` | Kurulu dil paketleri kaydı |
| `~/.local/share/translate/packs/<from>-<to>/` | Paket dosyaları + `pack.json` |
| `~/.local/share/translate/history.json` | Son çeviriler |
| `~/.local/share/translate/app/translate_app` | Kurulu Flutter arayüzü (popup + ana pencere) |

## Uç noktalar

### `GET /health`
`{ "ok": true, "name": "translate-daemon", "version": "0.3.0", "api": 1, "pid": 123 }`

### `GET /status`
Sürüm, bellek, `online` (bool), `lastOnlineError`, `offlineEngineLoaded`, `offlineModelsInMemory`, `packs` (id listesi),
`plugins` (`{ad: enabled}`), `pluginProcesses`, `paths`.
Motor `offline` ise ya da seçili sağlayıcının anahtarı yoksa `online` değeri `false` olur.

### `POST /translate`
İstek: `{ "text": "...", "from": "auto", "to": "tr", "engine": "auto|online|offline", "source": "manual" }` (`text` dışındakiler
isteğe bağlı; `to` verilmezse `config.targetLanguage`). `source` isteğin kaynağını belirtir (`selection`, `ocr`, `manual`, `cli`…);
sonuca, `translation` olayına ve geçmişe aynen yansır.

Yanıt (`TranslationResult`):
```json
{
  "text": "bank",
  "translation": "banka",
  "from": "en",
  "to": "tr",
  "engine": "online",            // online | offline
  "provider": "google",          // google (Google Cloud) | deepl | bergamot | none
  "dictionary": [],              // sözlük eklentisi açıksa en↔tr tek kelimede [{pos, terms: [{word, synonyms}]}]
  "fallbackReason": "...",       // yalnızca çevrimiçi başarısız olup yerel modele düşüldüyse
  "pivot": "en",                 // yalnızca İngilizce üzerinden iki aşamalı çevrimdışı çeviride
  "source": "selection",         // istekte verildiyse
  "ms": 120,
  "cached": false
}
```
Kaynak metin zaten hedef dildeyse otomatik olarak `config.alternateLanguage` diline çevrilir (Türkçe seçildiyse → İngilizce).

Çevrimiçi çeviri yalnız seçili sağlayıcının (`onlineProvider`) API anahtarı doluyken yapılır. Anahtar yokken `auto`
mod yalnız yerel modeli kullanır (`fallbackReason` eklenmez).

| HTTP | Kod | Anlamı |
|---|---|---|
| 400 | `empty_text`, `too_long`, `bad_request` | Boş metin, 20.000 karakterden uzun metin, geçersiz `engine` |
| 400 | `no_api_key` | `engine: "online"` ve seçili sağlayıcının anahtarı yok |
| 502 | `invalid_api_key` | Anahtar geçersiz |
| 502 | `access_denied` | Google Cloud erişimi reddetti: anahtar kısıtı, kapalı API ya da faturalandırma |
| 502 | `rate_limited`, `quota_exceeded` | Sağlayıcının hız ya da kota sınırı |
| 502 | `online_failed` | Ağ ya da sağlayıcı hatası |
| 503 | `no_pack` | Gerekli çevrimdışı paket kurulu değil |
| 503 | `unavailable` | `auto` modda çevrimiçi başarısız oldu ve uygun paket de yok |
| 500 | `engine_error`, `engine_stopped` | Yerel motor hatası (ör. işlemcide AVX2 yok; açıklama `message` içinde) |

502 hataları yalnız `engine: "online"` isteğinde istemciye döner; `auto` modda yerel modele geçilir.

### `POST /translate-selection`
İstek: `{ "to"?: "...", "engine"?: "..." }`. Seçili metni okur (Linux: PRIMARY seçimi) ve çevirir. Yanıt `TranslationResult`.
Seçim boşsa **400** `no_selection`.

### `GET /selection` → `{ "text": "..." }`
### `POST /clipboard` `{ "text": "..." }` → `{ "ok": true }` (panoya kopyalar)

### `GET /config`
```json
{
  "port": 47321, "targetLanguage": "tr", "alternateLanguage": "en",
  "engine": "auto", "onlineProvider": "google", "deeplApiKey": "••••abcd", "googleApiKey": "",
  "onlineTimeoutMs": 3500, "onlineRetryAfterSeconds": 30, "offlineIdleUnloadSeconds": 60,
  "historyLimit": 100, "popupCommand": "", "hasDeeplApiKey": true, "hasGoogleApiKey": false
}
```
`onlineProvider`: `google` (Google Cloud Translation Basic v2) ya da `deepl`. Anahtarlar yanıtta maskelenir.
### `PATCH /config` — yalnızca değişen alanlar gönderilir. Maskeli (`••••` ile başlayan) `deeplApiKey` ve `googleApiKey` yok sayılır; boş dize anahtarı siler. Yanıt: güncel `GET /config`.

### `GET /history` → `{ "items": [ { "id", "time", "text", "translation", "from", "to", "engine" } ] }` (yeni → eski)
### `DELETE /history` → `{ "ok": true }`

### Dil paketleri
- `GET /packs` → `{ "installed": [ { "id": "en-tr", "from": "en", "to": "tr", "version": "1.0", "source": "mozilla|custom" } ], "installing": [ { "id", "received", "total" } ] }`
- `GET /packs/catalog[?refresh=1]` → `{ "packs": [ { "id", "from", "to", "version", "size", "experimental", "installed" } ] }` (internet gerekir)
- `POST /packs` `{ "from": "en", "to": "de" }` → indirme bitince `{ "id", "version" }` (uzun sürebilir; ilerleme SSE ile gelir)
- `DELETE /packs/<id>` → `{ "id", "removed": true }`

### Eklentiler
- `GET /plugins` → `{ "plugins": [ { "name": "dictionary", "description": "...", "known": true, "enabled": false, ...eklentiye özgü alanlar } ], "processes": { "tray": { "running": false, "pid": null } } }`
- `PATCH /plugins/<ad>` `{ "enabled": true, ...diğer alanlar }` → `GET /plugins` ile aynı biçim.

Bilinen eklentiler (hepsi varsayılan **kapalı**):

| Ad | Alanlar | Ne yapar |
|---|---|---|
| `dictionary` | `enabled` | Tek kelimede en↔tr karşılıklar (gömülü Wiktionary verisi, CC BY-SA 4.0). |
| `tray` | `enabled` | Daemon, `translate-cli tray` sürecini başlatır/durdurur. |
| `ocr` | `enabled`, `languages` (ör. `"eng+tur"`) | Ekrandan çeviri (`translate-cli ocr-cli`). |

`plugins.json` elle değiştirilirse daemon bunu algılar (inotify) ve uygular.

### Kısayollar
Tuşların kaynağı masaüstüdür (KDE KGlobalAccel, GNOME gsettings); her istekte gerçek değer okunur.

- `GET /shortcuts` →
  `{ "supported": true, "desktop": "kde|gnome|other", "reason": null, "items": [ { "id": "popup", "label": "Seçimi çevir", "keys": "Alt+Q", "default": "Alt+Q" }, { "id": "ocr", "label": "Ekrandan çevir", "keys": "Alt+Shift+Q", "default": "Alt+Shift+Q" } ] }`
  `keys: ""` atanmamış demektir. Desteklenmeyen masaüstünde `supported: false` ve `reason` dolu gelir.
- `POST /shortcuts/check` `{ "id": "popup", "keys": "shift+alt+q" }` →
  `{ "ok": true, "normalized": "Alt+Shift+Q", "conflict": null, "warning": null }`. Hiçbir şey değiştirmez. Çakışmada `ok: false`
  ve `conflict: { "app": "Spectacle", "action": "..." }`. `warning`, yalnız yaygın uygulama içi kısayollarda doludur
  (`Ctrl+C`, `Alt+F4`…) ve `ok` değerini etkilemez; diğer uygulama içi kısayollar saptanamaz.
- `PATCH /shortcuts/<popup|ocr>` `{ "keys": "Ctrl+Alt+Y", "force"?: true }` → `GET /shortcuts` gövdesi. `keys: ""` kısayolu kaldırır.
  `force` yalnız `warning` içindir. Başka uygulamanın etkin kısayolu hiçbir durumda alınmaz ya da silinmez.
  Atama başarısız olursa ya da araya başka uygulama girerse eski kısayol geri gelir.

| HTTP | Kod | Anlamı |
|---|---|---|
| 400 | `invalid_shortcut` | Çözümlenemeyen tuş, değiştiricisiz ya da yalnız Shift'li tuş (Shift+F1…F12 geçerlidir) |
| 400 | `bad_request` | `keys`/`id` yok ya da yanlış tipte |
| 404 | `not_found` | Bilinmeyen kısayol kimliği |
| 409 | `shortcut_conflict` | Tuş dolu (iletide uygulama ve eylem adı) ya da `warning` var ve `force` verilmedi |
| 501 | `shortcuts_unsupported` | Masaüstü desteklenmiyor, kısayol hizmetine ulaşılamıyor ya da daemon taşınabilir kipte (`TRANSLATE_APP_HOME`) |
| 500 | `shortcut_failed` | Masaüstü kısayolu kabul etmedi |

### `GET /ocr/languages`
`{ "installed": ["eng", "tur"], "selected": ["eng", "tur"], "tesseract": true }` — kurulu Tesseract dilleri (`osd` ve `equ` hariç) ve
`ocr` eklentisinde seçili olanlar. Tesseract yoksa ya da 5 sn içinde yanıt vermezse `tesseract: false`, `installed: []`.

### `GET /events` (Server-Sent Events)
Olaylar (`event:` adı → `data:` JSON):
- `hello` → `{ version, api }`
- `translation` → `TranslationResult` (herhangi bir istemcinin yaptığı her çeviri)
- `config` → `GET /config` gövdesi
- `packs` → `GET /packs` gövdesi
- `pack-progress` → `{ id, received, total }`
- `plugins` → `{ plugins: [...] }`
- `history` → `{ items: [] }` (temizlenince)
- `shortcuts` → `GET /shortcuts` gövdesi (API üzerinden değişince; masaüstü ayarlarındaki değişiklik olay üretmez)

25 saniyede bir `: ping` yorum satırı gelir.

### `POST /ocr-translate` (`ocr` eklentisi açıkken)
İstek: `{ "from"?: "...", "to"?: "...", "textOnly"?: bool, "captureOnly"?: bool, "image"?: "...", "shortcut"?: bool }`. Daemon `translate-cli ocr-cli` sürecini o anda başlatır: kullanıcı ekrandan bölge
seçer (Spectacle / grim+slurp / maim), Tesseract yazıyı tanır, CLI `POST /translate` ile çevirir. Yanıt `TranslationResult` (`source: "ocr"`).
Hatalar: **409** `plugin_disabled` (eklenti kapalı) / `ocr_busy`, **400** `ocr_cancelled` (bölge seçilmedi), **422** `ocr_failed`
(Tesseract yok, metin bulunamadı…), **504** `ocr_timeout` (120 sn). Kullanıcı bölge seçerken yanıt gecikir; istemci zaman aşımı ≥ 130 sn olmalı.

- `textOnly: true`: metin okunur ama çevrilmez; yanıt `{ "text": "...", "source": "ocr" }`.
- `captureOnly: true`: yalnız bölge yakalanır; yanıt `{ "image": "<ad>", "source": "ocr" }`. Görüntü `image` ile okununca silinir.
- `image`: yakalanmış görüntü okunur (bölge seçtirilmez); `textOnly` ile birlikte kullanılabilir.
- `shortcut: true`: seçim bittikten sonraki 0,7 sn içinde gelen istek (birikmiş basış) `ocr_busy` alır. Süren seçim kesilmez.

### `POST /shutdown` → daemon'u kapatır.

## Popup / kısayol akışı

1. Kullanıcı kısayola basar → masaüstü `translate-cli popup` komutunu çalıştırır.
2. CLI daemon'u (çalışmıyorsa) başlatır, önceki popup'ı kapatır ve `translate_app --popup --port=<port>` sürecini başlatır.
3. Popup açılır açılmaz `POST /translate-selection` çağırır ve sonucu gösterir.
   Ekrandan çeviride (`translate-cli ocr`) panel `--ocr-file=<yol>` ile hemen ama gizli başlatılır. Bölge seçilince CLI dosyaya
   `{ "image": ... }` ya da `{ "error": { "code", "message" } }` yazar ve `<yol>.show` ile pencereyi gösterir; metin panelin içinde
   okunup çevrilir. Seçim iptal edilirse panel süreci hiç görünmeden kapatılır.
4. Flutter arayüzü kurulu değilse CLI çeviriyi masaüstü bildirimi olarak gösterir.
