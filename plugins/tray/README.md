# Sistem tepsisi eklentisi

Translate daemon’u için KDE StatusNotifierItem (`org.kde.StatusNotifierItem`) ve `com.canonical.dbusmenu` tabanlı hafif sistem tepsisi eklentisidir.

## Ne yapar?

- KDE Plasma sistem tepsisinde `accessories-dictionary` simgesi ve aktif motoru gösteren ipucu (**Otomatik** / **Çevrimiçi** / **Çevrimdışı**) gösterir.
- **Sol tık:** Seçili metni çevirir (`translate-cli popup`).
- **Sağ tık menüsü:**
  - **Seçimi çevir** — seçili metni çevirir (`translate-cli popup`).
  - **Pencereyi aç** — ana pencereyi açar (`translate-cli open`).
  - **Motor** — aktif çeviri motorunu (**Otomatik**, **Yalnız çevrimiçi**, **Yalnız çevrimdışı**) değiştirir.
  - **Tepsi simgesini gizle** — eklentiyi kapatır; daemon tepsi sürecini sonlandırır.
- Daemon değişikliklerini `GET /v1/events` SSE akışıyla izler (yoklama/polling yapmaz); eklenti kapalıyken süreç hiç çalışmaz.

## Gereksinimler

- Oturum D-Bus veri yolu ve `org.kde.StatusNotifierWatcher` destekli masaüstü ortamı (KDE Plasma vb.)

Eklenti `translate-cli` içindedir (`translate-cli tray`, daemon başlatır); Node.js ya da ek kurulum gerekmez.
Bu dizindeki JavaScript dosyaları eski sürümden kalmadır; kullanılmaz.

## Nasıl açılır?

Daemon çalışırken eklenti iki yoldan açılabilir:

1. **Yapılandırma dosyası ile:** `~/.config/translate/plugins.json` dosyasında (`TRANSLATE_APP_HOME` tanımlıysa `$TRANSLATE_APP_HOME/config/plugins.json`) diğer eklentileri koruyarak `tray` alanını açın. Daemon değişikliği otomatik algılar ve tepsi sürecini başlatır:

```json
{
  "tray": {
    "enabled": true
  }
}
```

2. **Daemon API / `translate-cli` ile:** Daemon’u başlattıktan sonra (`translate-cli daemon`) HTTP API üzerinden etkinleştirebilirsiniz:

```sh
curl -s -X PATCH http://127.0.0.1:47321/v1/plugins/tray \
  -H 'Content-Type: application/json' \
  -d '{"enabled":true}'
```

Kapatmak için tepsi menüsünden **Tepsi simgesini gizle** seçeneğini kullanın ya da `plugins.json` içinde `"enabled": false` yapın.
