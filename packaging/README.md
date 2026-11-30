# Linux Paketleme ve Kurulum Kılavuzu (RPM, DEB, AppImage)

Bu dizin, Rust tabanlı `translate-cli` daemon/CLI ikilisini ve Flutter arayüzünü (`translate_app`) Linux `x86_64` için **RPM**, **DEB** ve **AppImage** biçimlerinde üretmek ve konteynerde doğrulamak için gereken dosyaları içerir.

## Donanım Gereksinimi (AVX2)

Çevrimdışı çeviri motoru (`fxtranslate`), derleme sırasında `FXTRANSLATE_REQUIRE_SIMD=1` ile zorunlu SIMD/AVX2 desteğiyle derlenir.

- **Gereksinim:** `x86_64` mimarisinde **AVX2** destekli işlemci (2013 sonrası Intel Haswell / AMD Excavator ve üzeri).
- İşlemcinizde AVX2 desteğini kontrol etmek için:

```bash
grep -qw avx2 /proc/cpuinfo && echo "AVX2 destekleniyor" || echo "AVX2 yok"
```

AVX2 bulunmayan işlemcilerde ikili çalışırken `SIGILL` (geçersiz yönerge) hatası alınabilir.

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

### 1. systemd kullanıcı servisini etkinleştirme

```bash
systemctl --user daemon-reload
systemctl --user enable --now translate.service
```

Durum ve günlük kontrolü:

```bash
translate-cli status
journalctl --user -u translate.service -n 30
```

### 2. Çevrimdışı dil paketlerini kurma

Çevrimdışı çeviri için istediğiniz dil çiftlerini (ör. İngilizce ↔ Türkçe, ~45 MB) indirin:

```bash
translate-cli packs install en-tr tr-en
```

Diğer tüm dil çiftlerini görmek için: `translate-cli packs available`.

### 3. Klavye kısayolu atama (`translate-cli popup`)

Seçili metni anında çevirmek için masaüstü ortamınızda `translate-cli popup` komutuna bir kısayol (ör. `Alt+Q`) atayın:

- **KDE Plasma:** *Sistem Ayarları → Klavye → Kısayollar → Yeni Ekle → Komut...* → Komut: `translate-cli popup` (ya da uygulama listesindeki **Çeviri → Seçimi Çevir (Popup)** eylemine kısayol atayın).
  - İsteğe bağlı (Wayland'de popup'ın imleç altında ve başlık çubuksuz açılması için): *Sistem Ayarları → Pencere Yönetimi → Pencere Kuralları* altında pencere sınıfı `dev.berkay.translate_app` ve başlığı `Çeviri Popup` için *Yerleşim: Farenin altında (Zorla)*, *Diğerlerinin üstünde tut: Evet*, *Başlık çubuğu ve çerçeve yok: Evet* kuralını ekleyebilirsiniz.
- **GNOME:** *Ayarlar → Klavye → Kısayolları Görüntüle ve Özelleştir → Özel Kısayollar* → Komut: `translate-cli popup`.
- **Diğer masaüstleri / pencere yöneticileri (Sway, Hyprland, i3, XFCE vb.):** Kısayol yapılandırmanıza `translate-cli popup` komutunu ekleyin.

### 4. İsteğe bağlı sistem araçları

Pano okuma, OCR (ekrandan çeviri) ve ekran bölgesi seçimi için ilgili araçların kurulu olduğundan emin olun (paketlerde önerilen bağımlılık olarak tanımlıdır):

- **Pano:** `wl-clipboard` (Wayland) veya `xclip` (X11)
- **OCR:** `tesseract` + `eng` ve `tur` dil verileri (`tesseract-langpack-eng`/`tur` Fedora'da; `tesseract-ocr-eng`/`tur` Debian/Ubuntu'da)
- **Bölge seçimi (OCR):** `spectacle` / `kde-spectacle` veya `grim` + `slurp` (Wayland) veya `maim` (X11)

## Eski Kurulumdan Geçiş ve Çakışma Uyarısı

Daha önce `./scripts/install-linux.sh` (eski Node.js veya kullanıcı-içi kurulum) ile kurulum yaptıysanız aşağıdaki dosyalar sistem paketiyle **çakışır ve öncelik alır**:

- `~/.local/bin/translate-cli` (`PATH` içinde `/usr/bin/translate-cli`'dan önce gelir)
- `~/.config/systemd/user/translate.service` (`/usr/lib/systemd/user/translate.service` dosyasını gölgeler)
- `~/.local/share/translate/app/translate_app` (`translate-cli`, kullanıcı dizinindeki arayüzü `/usr/lib/translate/app/translate_app` yerine öncelikli çalıştırır)
- `~/.local/share/applications/dev.berkay.translate_app.desktop` ve `dev.berkay.translate-popup.desktop`

Sistem paketine geçmeden önce eski kurulumu kaldırın (ayarlarınız `~/.config/translate` ve kurulu dil paketleriniz `~/.local/share/translate/packs` **korunur**):

```bash
./scripts/uninstall-linux.sh
```

Veya eski kurulum dosyalarını elle temizleyin:

```bash
systemctl --user disable --now translate.service 2>/dev/null || true
rm -f ~/.config/systemd/user/translate.service \
      ~/.local/bin/translate-cli \
      ~/.local/share/applications/dev.berkay.translate_app.desktop \
      ~/.local/share/applications/dev.berkay.translate-popup.desktop
rm -rf ~/.local/share/translate/daemon ~/.local/share/translate/plugins ~/.local/share/translate/app
systemctl --user daemon-reload
```

Ardından sistem paketini kurup `systemctl --user enable --now translate.service` ile yeni Rust servisini başlatın.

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
   - **Çözüm A (Önerilen — ön planda kalıcı daemon):** Daemon'u ayrı ve kalıcı bir süreç olarak çalıştırın (ör. kendi kullanıcı `systemd` servisinizde `ExecStart=/mutlak/yol/Translate-<sürüm>-x86_64.AppImage daemon` şeklinde); böylece FUSE bağlamı daemon yaşadığı sürece açık kalır.
   - **Çözüm B (Bir kez çıkarıp kullanma):** FUSE sınırlaması olmadan kalıcı kullanım için AppImage'ı bir dizine çıkarın:
     ```bash
     ./Translate-<sürüm>-x86_64.AppImage --appimage-extract
     mv squashfs-root ~/.local/opt/translate-appimage
     # Daemon ve kısayollar ~/.local/opt/translate-appimage/AppRun üzerinden güvenle çalışır
     ```
2. **Masaüstü entegrasyonu:** AppImage sisteme `systemd` servisi veya `.desktop` dosyası kurmaz. Sistem servisi, uygulama menüsü ve kısayol entegrasyonu için bu adımları elle eklemeniz (ya da AppImageLauncher kullanmanız) gerekir; tam masaüstü entegrasyonu için RPM veya DEB paketleri önerilir.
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
