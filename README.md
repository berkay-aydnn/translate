# Çeviri — arka planda çalışan masaüstü çeviri aracı

Bir metni seçin, kısayola basın (varsayılan **Alt+Q**). Çeviri, imlecin yanında açılan küçük bir popup'ta görünür.
İnternet varken Google ile çeviri yapılır. İnternet yoksa Mozilla'nın Firefox'ta kullandığı yerel modellere geçilir.
Ücretsizdir, kota yoktur ve veritabanı gerekmez.

- **Arka planda çalışır.** Daemon systemd kullanıcı servisi olarak oturumla birlikte başlar. Arayüz kapalıyken de kısayol çalışır.
- **Çevrimiçi ve çevrimdışı.** Ağ hatasında otomatik olarak yerel modele geçer, 30 sn boyunca ağı beklemeden yerelden devam eder.
- **Hafif.** Daemon boşta ~65-70 MB kullanır (`--jitless`, `fetch` yerine `node:https`). Yerel model yalnızca gerektiğinde ayrı bir süreçte yüklenir
  (~0,4 sn) ve 1 dk kullanılmazsa süreç kapatılıp bellek tamamen geri verilir. Popup yalnızca açıkken çalışır.
- **Dil paketleri.** Mozilla kataloğundaki 116 dil çiftinden istediğiniz kurulabilir, kendi modelinizi de ekleyebilirsiniz.
- **Eklentiler.** Sözlük modu, sistem tepsisi ve ekrandan çeviri (OCR) isteğe bağlıdır. Hepsi varsayılan olarak kapalıdır
  ve kapalıyken hiç yüklenmez.

## Mimari

```
 kısayol ─► translate-cli popup ─► translate_app --popup (Flutter)
                     │                      │ HTTP (127.0.0.1)
                     ▼                      ▼
              ┌───────────────── daemon (Node.js) ─────────────────┐
              │ seçili metin (wl-paste/xclip) · önbellek · geçmiş  │
              │ Google / DeepL ──hata──► Bergamot (WASM alt süreç) │
              │ plugins.json ─► tepsi süreci · OCR · sözlük        │
              └────────────────────────────────────────────────────┘
```

| Dizin | İçerik |
|---|---|
| `daemon/` | Node.js daemon ve `translate-cli` (bağımlılık yok, Node ≥ 20) |
| `app/` | Flutter arayüzü: popup + ana pencere (ayarlar, paketler, eklentiler, geçmiş) |
| `plugins/tray/` | Sistem tepsisi simgesi (KDE StatusNotifierItem) |
| `plugins/ocr/` | Ekrandan çeviri (bağımsız CLI) |
| `scripts/` | Linux kurulum/kaldırma betikleri |
| `docs/API.md` | Daemon HTTP API'si (tüm istemciler bunu kullanır) |

## Kurulum (Linux)

Gereksinimler: Node.js ≥ 20, `wl-clipboard` (Wayland) ya da `xclip` (X11), `libnotify`.
Arayüzü derlemek için ayrıca Flutter ve Linux masaüstü araçları gerekir (`clang cmake ninja-build gtk3-devel`).

```bash
git clone https://github.com/berkay-aydnn/translate.git && cd translate
(cd app && flutter build linux --release)   # isteğe bağlı: popup arayüzü
./scripts/install-linux.sh                   # SHORTCUT="Ctrl+Alt+Y" ile kısayolu değiştirebilirsiniz
```

Betik sudo gerektirmez. Yaptıkları:
1. Dosyaları `~/.local/share/translate/` altına kopyalar ve `~/.local/bin/translate-cli` komutunu oluşturur.
2. `translate.service` systemd kullanıcı servisini kurup başlatır.
3. Kısayolu atar (KDE Plasma ya da GNOME).
4. KDE'de popup'ı imlecin altında ve her zaman üstte açan KWin kuralını ekler.
5. `en-tr` ve `tr-en` çevrimdışı paketlerini indirir (~45 MB).

Kaldırmak için `./scripts/uninstall-linux.sh` çalıştırın. `PURGE=1` ile ayarlar ve paketler de silinir.

> **Wayland notu:** Wayland'de uygulamalar pencerelerini kendileri konumlandıramaz. Popup'ın imlecin yanında açılmasını
> KDE'de kurulum betiğinin eklediği KWin kuralı sağlar. GNOME'da popup ekranın ortasında açılır.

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
```

Kaynak metin zaten hedef dildeyse otomatik olarak alternatif dile çevrilir: Türkçe bir metin seçerseniz İngilizcesi gelir.

## Ayarlar — `~/.config/translate/config.json`

| Anahtar | Varsayılan | Açıklama |
|---|---|---|
| `targetLanguage` | `tr` | Hedef dil |
| `alternateLanguage` | `en` | Metin zaten hedef dildeyse çevrilecek dil |
| `engine` | `auto` | `auto` (çevrimiçi, olmazsa yerel) · `online` · `offline` |
| `onlineProvider` | `google` | `google` (anahtarsız) · `deepl` (`deeplApiKey` gerekir) |
| `deeplApiKey` | | DeepL API anahtarı (ücretsiz plan: ayda 500 bin karakter) |
| `onlineTimeoutMs` | `3500` | Bu süre aşılırsa yerel modele geçilir |
| `onlineRetryAfterSeconds` | `30` | Ağ hatasından sonra çevrimiçinin yeniden deneneceği süre |
| `offlineIdleUnloadSeconds` | `60` | Yerel model bu süre kullanılmazsa bellekten atılır (0 = hiç) |
| `historyLimit` | `100` | Geçmişte tutulacak çeviri sayısı (0 = kapalı) |
| `port` | `47321` | Daemon portu (yalnız 127.0.0.1) |
| `popupCommand` | | Popup binary'si (boşsa kurulu konum kullanılır) |

Ayarlar arayüzden, `translate-cli config set` ile ya da dosyayı düzenleyerek değiştirilebilir. Dosyayı elle değiştirdiyseniz
daemon'u yeniden başlatın: `systemctl --user restart translate`.

## Dil paketleri

Çevrimdışı çeviri, Mozilla'nın Firefox Translations için eğittiği [Bergamot](https://browser.mt/) modelleriyle yapılır.
Her yön ayrı bir pakettir (`en-tr` ve `tr-en` gibi) ve paket başına ~20-40 MB yer kaplar.

```bash
translate-cli packs                    # kurulu paketler
translate-cli packs available          # Mozilla kataloğu (116 çift)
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

İsteğe bağlı özellikler tek bir dosyadan açılıp kapatılır. Hepsi **varsayılan olarak kapalıdır** ve kapalıyken kodları
yüklenmez, süreçleri başlatılmaz. Arayüzdeki *Eklentiler* sekmesinden ya da dosyayı düzenleyerek değiştirebilirsiniz.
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
| `dictionary` | Tek kelime seçildiğinde kelime türlerini (isim, fiil…) ve eş anlamlıları gösterir. Çevrimdışıyken düz çeviri verir. | İstek başına birkaç KB fazladan veri |
| `tray` | Sistem tepsisinde simge gösterir: seçimi çevir, pencereyi aç, motor seçimi | Açıkken ayrı küçük bir süreç |
| `ocr` | Ekranın seçilen bölgesindeki yazıyı tanıyıp çevirir (`tesseract` gerekir) | Yalnızca kullanıldığı anda |

## Windows ve macOS

Platforma özgü kod tek bir yerde toplanmıştır: `daemon/src/platform/` altında `linux.js`, `win32.js` ve `darwin.js`.
Her dosya aynı arayüzü sunar: seçili metni okuma, bildirim, panoya kopyalama ve popup binary'sinin konumu. Windows ve macOS
dosyaları şimdilik iskelettir ve henüz test edilmedi. Flutter projesinde de `windows/` ve `macos/` hedefleri hazırdır.
Bu platformlarda kısayol ve otomatik başlatma (Windows için Görev Zamanlayıcı, macOS için LaunchAgent) ayrıca eklenecek.

## Geliştirme

```bash
cd daemon && npm test                                   # birim testleri
TRANSLATE_APP_HOME=/tmp/tr TRANSLATE_APP_PORT=47399 \
  node daemon/bin/translate-cli.js daemon               # gerçek ayarlara dokunmadan çalıştır
```

HTTP API'nin tamamı [`docs/API.md`](docs/API.md) dosyasındadır.

## Lisanslar ve notlar

- Bu proje: [MIT](LICENSE).
- `daemon/vendor/bergamot/`: [bergamot-translator](https://github.com/browsermt/bergamot-translator), MPL-2.0.
- Çeviri modelleri Mozilla tarafından yayımlanır ve kurulum sırasında Mozilla'nın sunucusundan indirilir. Depoya dahil değildir.
  Lisans koşulları için [mozilla/firefox-translations-models](https://github.com/mozilla/firefox-translations-models) deposuna bakın.
- Google çevirisi, Google Translate'in anahtarsız ve resmi olmayan uç noktasını kullanır. Kişisel kullanım içindir.
  Çok yoğun kullanımda Google geçici olarak engelleyebilir; bu durumda uygulama otomatik olarak yerel modele geçer.
