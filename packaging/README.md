# Linux Paketleme ve Kurulum Kılavuzu (RPM, DEB, AppImage)

Bu dizin, Rust tabanlı `translate-cli` daemon/CLI ikilisini ve Flutter arayüzünü (`translate_app`) Linux `x86_64` için **RPM**, **DEB** ve **AppImage** biçimlerinde üretmek ve konteynerde doğrulamak için gereken dosyaları içerir.

## Donanım Gereksinimi (AVX2)

Çevrimdışı çeviri motoru (`fxtranslate`), derleme sırasında `FXTRANSLATE_REQUIRE_SIMD=1` ile zorunlu SIMD/AVX2 desteğiyle derlenir.

- **Gereksinim:** `x86_64` mimarisinde **AVX2** destekli işlemci (2013 sonrası Intel Haswell / AMD Excavator ve üzeri).
- İşlemcinizde AVX2 desteğini kontrol etmek için:

```bash
grep -qw avx2 /proc/cpuinfo && echo "AVX2 destekleniyor" || echo "AVX2 yok"
```

AVX2 bulunmayan işlemcilerde daemon çalışır; çevrimdışı çeviri isteği "bu işlemci AVX2 desteklemediği için çevrimdışı çeviri
kullanılamıyor" hatasıyla döner (`SIGILL` ile çökme olmaz). Kendi DeepL ya da Google Cloud anahtarınızla çevrimiçi çeviri kullanılabilir.

## Paket Yerleşimi (RPM / DEB)

| Yol | Açıklama |
|---|---|
| `/usr/bin/translate-cli` | Rust daemon ve komut satırı aracı |
| `/usr/lib/translate/app/` | Flutter arayüz paketi (`translate_app`, `lib/`, `data/`) |
| `/usr/lib/systemd/user/translate.service` | `systemd` kullanıcı servisi (`ExecStart=/usr/bin/translate-cli daemon`) |
| `/usr/share/applications/dev.berkay.translate_app.desktop` | Masaüstü başlatıcısı (`open` ve `popup` eylemi) |
| `/usr/share/metainfo/dev.berkay.translate_app.metainfo.xml` | AppStream üstverisi |
| `/usr/share/icons/hicolor/{scalable,256x256}/apps/dev.berkay.translate_app.{svg,png}` | Uygulama simgesi |
| `/usr/share/licenses/translate/` (RPM) / `/usr/share/doc/translate/` (DEB) | Proje MIT lisansı, `fxtranslate` MPL-2.0 metni ve kaynak adresi, Rust bağımlılık lisans listesi, Flutter `NOTICES` |

**Not:** Paket kurulum betikleri kullanıcı ev dizinine (`$HOME`) dokunmaz ve servisi zorla etkinleştirmez; yalnızca sistemin `systemd` preset kuralını uygular. Node.js bağımlılığı yoktur.

## Kurulum Sonrası Adımlar (RPM / DEB)

Paket kurulduktan sonra (ör. `sudo dnf install ./translate-*.rpm` veya `sudo apt install ./translate_*_amd64.deb`) aşağıdaki adımları kendi kullanıcınızla (`sudo` olmadan) çalıştırın:

### 1. Kullanıcı kurulumu

```bash
translate-cli setup                      # --shortcut Alt+Q, --ocr-shortcut Alt+Shift+Q (varsayılanlar), --no-service, --no-shortcut, --dry-run
```

Komut `/usr/lib/systemd/user/translate.service` servisini etkinleştirip başlatır, KDE Plasma ya da GNOME'da `translate-cli popup` (Alt+Q)
ve `translate-cli ocr` (Alt+Shift+Q) kısayollarını atar ve KDE'de popup için KWin kuralını ekler. Tekrar çalıştırılabilir; `translate-cli setup --remove` geri alır.
Diğer masaüstlerinde (Sway, Hyprland, i3, XFCE vb.) kısayol yapılandırmanıza `translate-cli popup` ve `translate-cli ocr` komutlarını elle ekleyin.

Durum ve günlük kontrolü:

```bash
translate-cli status
journalctl --user -u translate.service -n 30
```

### 2. Çevrimdışı dil paketlerini kurma

`setup` paket kurmaz. İstediğiniz dil çiftlerini (ör. İngilizce ↔ Türkçe, ~45 MB) indirin ya da uygulamayı açıp kurun:

```bash
translate-cli packs install en-tr tr-en
```

Diğer tüm dil çiftlerini görmek için: `translate-cli packs available`.

### İsteğe bağlı sistem araçları

Pano okuma, OCR (ekrandan çeviri) ve ekran bölgesi seçimi için ilgili araçların kurulu olduğundan emin olun (paketlerde önerilen bağımlılık olarak tanımlıdır):

- **Pano:** `wl-clipboard` (Wayland) veya `xclip` (X11)
- **OCR:** `tesseract` + `eng` ve `tur` dil verileri (`tesseract-langpack-eng`/`tur` Fedora'da; `tesseract-ocr-eng`/`tur` Debian/Ubuntu'da)
- **Bölge seçimi (OCR):** `spectacle` / `kde-spectacle` veya `grim` + `slurp` (Wayland) veya `maim` (X11)

## Eski Kurulumdan Geçiş

Eski Node.js (ya da kaynaktan kullanıcı-içi) kurulumunun dosyaları sistem paketinden **önceliklidir**. Paketi kurduktan sonra
sistemdeki ikiliyle `setup` çalıştırın (`PATH`'te eski sarmalayıcı öne geçtiği için tam yolu yazın):

```bash
/usr/bin/translate-cli setup
```

Eski Node kurulumu bulunursa `setup` şunları silmeden `.node-yedek` adıyla taşır ve ekrana yazar:
`~/.config/systemd/user/translate.service`, `~/.local/bin/translate-cli`, bunu çağıran `.desktop` başlatıcıları ve
`~/.local/share/translate/app`. Ayarlar, dil paketleri ve geçmiş korunur. `translate-cli setup --remove` taşınanları geri koyar.

Kaynaktan **Rust** sürümü kurduysanız paketi kullanmadan önce `./scripts/uninstall-linux.sh` çalıştırın.

## AppImage Kullanımı ve Kısıtları

AppImage doğrudan çalıştırılabilir ve `AppRun` tüm argümanları içindeki `translate-cli` ikilisine geçirir (`<exe>/../lib/translate/app/translate_app` yolu otomatik bulunur):

```bash
chmod +x Translate-<sürüm>-x86_64.AppImage
./Translate-<sürüm>-x86_64.AppImage help
```

FUSE bulunmayan ortamlarda (ör. konteyner veya FUSE2 eksik sistemler) `--appimage-extract-and-run` kullanılabilir:

```bash
./Translate-<sürüm>-x86_64.AppImage --appimage-extract-and-run help
```

### AppImage Kısıtları (Servis, Kısayol ve Mount Ömrü)

1. **Mount sökülünce daemon sınırı:** Kısa ömürlü bir komut (ör. `./Translate.AppImage "Hello"` veya `./Translate.AppImage popup`) daemon çalışmıyorken çalıştırılırsa `translate-cli`, arka planda kendi `/proc/self/exe` yolundan bir daemon başlatmaya çalışır. Ancak kısa komut sonlandığında AppImage FUSE bağlamı (`/tmp/.mount_*`) veya `--appimage-extract-and-run` geçici dizini sökülüp temizlenir; bu durumda arka planda kalan daemon ya da sonradan açacağı `engine-worker` / `translate_app` süreçleri çalışamaz veya ölür.
   - **Çözüm A (Önerilen):** `./Translate-<sürüm>-x86_64.AppImage setup` çalıştırın. Yazılan kullanıcı servisi
     `ExecStart=<AppImage yolu> daemon` kullanır; AppImage bağlamı daemon yaşadığı sürece açık kalır. AppImage taşınırsa komutu yineleyin.
   - **Çözüm B (Bir kez çıkarıp kullanma):** FUSE sınırlaması olmadan kalıcı kullanım için AppImage'ı bir dizine çıkarın:
     ```bash
     ./Translate-<sürüm>-x86_64.AppImage --appimage-extract
     mv squashfs-root ~/.local/opt/translate-appimage
     ~/.local/opt/translate-appimage/usr/bin/translate-cli setup
     ```
2. **Masaüstü entegrasyonu:** AppImage kendiliğinden bir şey kurmaz. `setup`, kullanıcı servisini, kısayolu, KWin kuralını ve
   uygulama menüsü girdisini yazar (simge `~/.local/share/icons/hicolor` altına yazılır). Tam masaüstü entegrasyonu için RPM veya DEB paketleri önerilir.
3. **Sistem kütüphaneleri:** AppImage, GTK3 (`libgtk-3`), `libstdc++`, `libnotify` (`notify-send`) ve isteğe bağlı pano/OCR araçlarını ana sistemden kullanır.

## Paketleri Derleme ve Doğrulama

Tüm derleme ve doğrulama adımları rootless **Podman** konteynerlerinde çalışır; `sudo` gerekmez ve ana sisteme hiçbir paket kurulmaz. İkililer geniş glibc uyumluluğu için **Debian 12 (glibc 2.36)** içinde derlenir.

```bash
# RPM, DEB ve AppImage paketlerini dist/ dizinine üretir
./packaging/build.sh

# Konteynerlerde (Fedora, Debian 12, Ubuntu 24.04, AppImage + linter'lar) doğrular
./packaging/validate.sh
```

İndirilen araçlar (`rust`, `appimagetool`, `type2-runtime`, yedek `flutter 3.50.1`) sabit sürüm ve SHA-256 özeti ile doğrulanır. Ana makinede `~/development/flutter` altında Flutter `3.50.1` mevcutsa salt okunur (`:ro`) bağlanıp konteyner içine kopyalanır.
