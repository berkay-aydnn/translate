# Çeviri

Flutter masaüstü arayüzü, çeviri daemon'una yalnızca yerel HTTP üzerinden bağlanır. Daemon'u proje kökünden `rust/target/release/translate-cli daemon` ile başlatabilirsiniz.

## Linux derlemesi

`app/` dizininde Flutter SDK'nın doğrudan yolunu kullanın.

```sh
~/.local/share/flutter-sdk/bin/flutter pub get
~/.local/share/flutter-sdk/bin/flutter analyze
~/.local/share/flutter-sdk/bin/flutter test
~/.local/share/flutter-sdk/bin/flutter build linux --release
```

Çalıştırılabilir dosya ve yanındaki kitaplıklar `build/linux/x64/release/bundle/` dizinine çıkar. Linux uygulama kimliği `dev.berkay.translate_app` ve çalıştırılabilir dosyanın adı `translate_app` olur. Dağıtım sırasında `bundle/` içeriğini birlikte taşıyın.

## Kullanım

```sh
# Ana pencere
./build/linux/x64/release/bundle/translate_app

# Seçili metni çeviren popup
./build/linux/x64/release/bundle/translate_app --popup --port=47321
```

- `--popup` seçim çevirisini açar. Kaynak alanında Enter ile yeniden çevirebilir ve Shift+Enter ile satır ekleyebilirsiniz. Esc veya pencerenin odağını kaybetmesi popup'ı kapatır.
- `--port=<port>` iki modda da geçerlidir. Argüman verilmezse port `~/.config/translate/config.json` dosyasından okunur. Varsayılan port `47321` olur.
- Ana pencerede Ctrl+Enter çeviriyi başlatır.
- KDE Wayland'de KWin kuralı, tam başlığı `Çeviri Popup` olan pencerenin konumunu ve üstte kalmasını yönetir.
- Ekrandan çeviri düğmesi, OCR eklentisi açıldığında görünür. Bölge seçimi ve metin tanıma daemon tarafından başlatılır.
