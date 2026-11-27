# Daemon HTTP API (v1)

Daemon yalnızca `http://127.0.0.1:<port>/v1` adresinde dinler. Varsayılan port **47321** (`config.json` → `port`).
İstemciler (Flutter arayüzü, tepsi eklentisi, CLI) yalnızca bu API'yi kullanır; veritabanı yoktur.

- Gövdeler JSON'dur (`Content-Type: application/json`).
- `Origin` başlığı olan istekler (tarayıcılar) ve `127.0.0.1:<port>` / `localhost:<port>` dışındaki `Host` başlıkları **403** alır.
- Hata yanıtı her zaman: `{ "error": { "code": "<makine kodu>", "message": "<Türkçe açıklama>" } }`

## Dosyalar (Linux)

| Dosya | İçerik |
|---|---|
| `~/.config/translate/config.json` | Genel ayarlar (aşağıdaki `GET /config`) |
| `~/.config/translate/plugins.json` | Eklentilerin açma/kapama kaynağı |
| `~/.config/translate/packs.json` | Kurulu dil paketleri kaydı |
| `~/.local/share/translate/packs/<from>-<to>/` | Paket dosyaları + `pack.json` |
| `~/.local/share/translate/history.json` | Son çeviriler |
| `~/.local/share/translate/app/translate_app` | Kurulu Flutter arayüzü (popup + ana pencere) |

## Uç noktalar

### `GET /health`
`{ "ok": true, "name": "translate-daemon", "version": "0.1.0", "api": 1, "pid": 123 }`

### `GET /status`
Sürüm, bellek, `online` (bool), `lastOnlineError`, `offlineEngineLoaded`, `offlineModelsInMemory`, `packs` (id listesi),
`plugins` (`{ad: enabled}`), `pluginProcesses`, `paths`.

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
  "provider": "google",          // google | deepl | bergamot | none
  "dictionary": [                // yalnız "dictionary" eklentisi açıkken, tek kelimede ve çevrimiçiyken dolu
    { "pos": "noun", "terms": [ { "word": "banka", "synonyms": ["bank", "banking house"], "score": 0.48 } ] }
  ],
  "fallbackReason": "...",       // yalnızca çevrimiçi başarısız olup yerel modele düşüldüyse
  "pivot": "en",                 // yalnızca İngilizce üzerinden iki aşamalı çevrimdışı çeviride
  "source": "selection",         // istekte verildiyse
  "ms": 120,
  "cached": false
}
```
Kaynak metin zaten hedef dildeyse otomatik olarak `config.alternateLanguage` diline çevrilir (Türkçe seçildiyse → İngilizce).

Hata kodları: `empty_text`, `too_long` (20.000 karakter), `online_failed`, `rate_limited`, `no_pack`, `unavailable`.

### `POST /translate-selection`
İstek: `{ "to"?: "...", "engine"?: "..." }`. Seçili metni okur (Linux: PRIMARY seçimi) ve çevirir. Yanıt `TranslationResult`.
Seçim boşsa **400** `no_selection`.

### `GET /selection` → `{ "text": "..." }`
### `POST /clipboard` `{ "text": "..." }` → `{ "ok": true }` (panoya kopyalar)

### `GET /config`
```json
{
  "port": 47321, "targetLanguage": "tr", "alternateLanguage": "en",
  "engine": "auto", "onlineProvider": "google", "deeplApiKey": "••••abcd", "hasDeeplApiKey": true,
  "onlineTimeoutMs": 3500, "onlineRetryAfterSeconds": 30, "offlineIdleUnloadSeconds": 180,
  "historyLimit": 100, "popupCommand": ""
}
```
### `PATCH /config` — yalnızca değişen alanlar gönderilir. Maskeli (`••••` ile başlayan) `deeplApiKey` yok sayılır. Yanıt: güncel `GET /config`.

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
| `dictionary` | `enabled` | Tek kelimede `dictionary` alanını doldurur (yalnız çevrimiçi Google). |
| `tray` | `enabled` | Daemon, `plugins/tray/index.js` sürecini başlatır/durdurur. |
| `ocr` | `enabled`, `languages` (ör. `"eng+tur"`) | Ekrandan çeviri. `plugins/ocr/` altındaki bağımsız CLI. |

`plugins.json` elle değiştirilirse daemon bunu algılar (inotify) ve uygular.

### `GET /events` (Server-Sent Events)
Olaylar (`event:` adı → `data:` JSON):
- `hello` → `{ version, api }`
- `translation` → `TranslationResult` (herhangi bir istemcinin yaptığı her çeviri)
- `config` → `GET /config` gövdesi
- `packs` → `GET /packs` gövdesi
- `pack-progress` → `{ id, received, total }`
- `plugins` → `{ plugins: [...] }`
- `history` → `{ items: [] }` (temizlenince)

25 saniyede bir `: ping` yorum satırı gelir.

### `POST /ocr-translate` (`ocr` eklentisi açıkken)
İstek: `{ "from"?: "...", "to"?: "..." }`. Daemon `plugins/ocr/bin/translate-ocr.js` CLI'ını o anda başlatır: kullanıcı ekrandan bölge
seçer (Spectacle / grim+slurp / maim), Tesseract yazıyı tanır, CLI `POST /translate` ile çevirir. Yanıt `TranslationResult` (`source: "ocr"`).
Hatalar: **409** `plugin_disabled` (eklenti kapalı) / `ocr_busy`, **400** `ocr_cancelled` (bölge seçilmedi), **422** `ocr_failed`
(Tesseract yok, metin bulunamadı…), **504** `ocr_timeout` (120 sn). Kullanıcı bölge seçerken yanıt gecikir; istemci zaman aşımı ≥ 130 sn olmalı.

### `POST /shutdown` → daemon'u kapatır.

## Popup / kısayol akışı

1. Kullanıcı kısayola basar → masaüstü `translate-cli popup` komutunu çalıştırır.
2. CLI daemon'u (çalışmıyorsa) başlatır, önceki popup'ı kapatır ve `translate_app --popup --port=<port>` sürecini başlatır.
3. Popup açılır açılmaz `POST /translate-selection` çağırır ve sonucu gösterir.
4. Flutter arayüzü kurulu değilse CLI çeviriyi masaüstü bildirimi olarak gösterir.
