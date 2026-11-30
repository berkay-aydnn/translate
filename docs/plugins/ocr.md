# Ekrandan çeviri (OCR)

Kısayola bastığınızda ekranda bir bölge seçersiniz. Eklenti, o bölgedeki metni Tesseract ile yerel olarak okur ve çeviri için Translate daemon’una gönderir. Çevirinin çevrimiçi veya çevrimdışı yapılmasını daemon ayarları belirler. Komut seçimin ardından sonucu JSON olarak standart çıktıya yazar ve çıkar. `--notify` ile sonuç masaüstü bildiriminde de görünür.

## Fedora kurulumu

Çalışan Translate daemon’u gerekir; OCR `translate-cli` içindedir, Node.js gerekmez. KDE Plasma 6 Wayland için Spectacle kullanın. Eklenti Spectacle'ı kendi geçici ayarıyla "fareyi bırakınca yakala" modunda açar: bölgeyi sürükleyip bıraktığınız anda yakalanır, Enter ile onay gerekmez. Sizin Spectacle ayarlarınız değişmez.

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

## Kısayol

`translate-cli setup` KDE ve GNOME'da **Alt+Shift+Q** kısayolunu atar (`--ocr-shortcut` ile değiştirilebilir). Tuş doluysa atama
yapılmaz ve uyarı verilir; kısayolu uygulamanın ayarlarından seçebilirsiniz. Sonuç Alt+Q'daki gibi panelde açılır
(arayüz kurulu değilse bildirim gelir). Eklenti kapalıyken basılırsa panel *Eklentiler* bölümünü açmayı önerir.

Diğer masaüstlerinde ya da elle eklemek isterseniz (KDE örneği):

1. Sistem Ayarları’nda **Klavye → Kısayollar** sayfasını açın.
2. **Yeni Ekle → Komut veya Betik** ile aşağıdaki komutu ekleyin. KDE oturumunun `PATH` değişkeninde `translate-cli` yoksa tam yolunu (AppImage’da AppImage dosyasının yolunu) girin.
3. Komuta bir tuş birleşimi atayın. Kısayola bastıktan sonra çevrilecek bölgeyi sürükleyerek seçin.

```sh
translate-cli ocr
# ya da daemon’un OCR sürecini doğrudan çalıştırın: translate-cli ocr-cli --notify
```


## Testler

`rust` dizininde `cargo test ocr` çalıştırın. Testler Tesseract, ekran yakalama araçları veya çalışan bir daemon gerektirmez.
