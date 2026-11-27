# Ekrandan çeviri (OCR)

Kısayola bastığınızda ekranda bir bölge seçersiniz. Eklenti, o bölgedeki metni Tesseract ile yerel olarak okur ve çeviri için Translate daemon’una gönderir. Çevirinin çevrimiçi veya çevrimdışı yapılmasını daemon ayarları belirler. Komut seçimin ardından sonucu JSON olarak standart çıktıya yazar ve çıkar. `--notify` ile sonuç masaüstü bildiriminde de görünür.

## Fedora kurulumu

Node.js 20 veya üzeri ve çalışan Translate daemon’u gerekir. KDE Plasma 6 Wayland için Spectacle kullanın. Eklenti Spectacle'ı kendi geçici ayarıyla "fareyi bırakınca yakala" modunda açar: bölgeyi sürükleyip bıraktığınız anda yakalanır, Enter ile onay gerekmez. Sizin Spectacle ayarlarınız değişmez.

```sh
sudo dnf install spectacle tesseract tesseract-langpack-eng tesseract-langpack-tur
# Masaüstü bildirimi için notify-send eksikse:
sudo dnf install libnotify
```

Spectacle yoksa, uyumlu Wayland oturumlarında `grim` ve `slurp` kullanılır (`sudo dnf install grim slurp`). X11’de Spectacle’ın ardından `maim` ve ImageMagick’in `import` aracı denenir (`sudo dnf install maim` veya `sudo dnf install ImageMagick`).

## OCR’ı açma

Varsayılan ayar dosyası `~/.config/translate/plugins.json` olur. `XDG_CONFIG_HOME` tanımlıysa dosya `$XDG_CONFIG_HOME/translate/plugins.json` yolundadır. Taşınabilir kurulumda `TRANSLATE_APP_HOME` önceliklidir ve `$TRANSLATE_APP_HOME/config/plugins.json` kullanılır.

Dosyayı oluşturup aşağıdaki ayarı ekleyin. Dosya zaten varsa diğer eklenti ayarlarını koruyarak `ocr` alanını düzenleyin.

```json
{
  "ocr": {
    "enabled": true,
    "languages": "eng+tur"
  }
}
```

`enabled` yalnızca JSON değeri `true` olduğunda OCR’ı açar. `languages` OCR’ın tanıyacağı Tesseract dilleridir. Kodları `+` ile ayırın ve karşılık gelen dil paketlerini kurun. Alan belirtilmezse varsayılan `eng+tur` kullanılır. Çevirinin kaynak ve hedef dilini daemon belirler. İsterseniz komuta `--from en` veya `--to tr` ekleyebilirsiniz.

## KDE kısayolu

1. Sistem Ayarları’nda **Klavye → Kısayollar** sayfasını açın.
2. **Yeni Ekle → Komut veya Betik** ile aşağıdaki komutu ekleyin. Depo yolunu kendi kurulumunuza göre düzenleyin. KDE oturumunun `PATH` değişkeninde Node yoksa `node` yerine çalıştırılabilir dosyanın tam yolunu girin.
3. Komuta bir tuş birleşimi atayın. Kısayola bastıktan sonra çevrilecek bölgeyi sürükleyerek seçin.

```sh
translate-cli ocr
# ya da doğrudan: node "<depo yolu>/plugins/ocr/bin/translate-ocr.js" --notify
```

## Testler

`plugins/ocr` dizininde `node --test` çalıştırın. Testler Tesseract, ekran yakalama araçları veya çalışan bir daemon gerektirmez.
