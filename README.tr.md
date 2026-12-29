# Raito Kernel Uploader

Raito ROM (Galaxy S20 FE için One UI 9, SM-G780G, SM-G781B, SM-G7810 ve SM-G781N) sürüm zip'ini `adb sideload` ile kurar. ROM'un
kurulum uygulamasıdır: her adımdan önce denetler, adım adım yönlendirir. Hiçbir şeyi formatlamaz veya silmez.

SM-G7810 ve SM-G781N için ROM 2026.12.23 ya da daha yenisi gerekir.

Bu uygulama ilk kurulum ve tam zip içindir. Raito ROM 1.0.1'den sonraki küçük güncellemeleri telefondaki **Raito Kernel**
uygulaması kurar.

English: [README.md](README.md)

Projenin Telegram grubu: [t.me/raitoproject](https://t.me/raitoproject)

## İndirme

Windows: [Releases](https://github.com/YatogamiRaito/raito-kernel-uploader/releases) sayfasından
`raito-kernel-uploader.exe` ve `.sha256` dosyası. Tek dosyadır, kurulum gerekmez. Exe henüz imzalı değil; Windows
"Windows bilgisayarınızı korudu" derse **Ek bilgi**, sonra **Yine de çalıştır**. Linux ve macOS'ta
`cargo build --release` ile derlenir.

## Kullanım

Zip'i ve `.sha256` dosyasını yan yana koyun, sonra:

- `raito-kernel-uploader.exe`'ye çift tıklayın: bir pencere açılır, yanındaki zip'i seçer ya da zip'i pencereye (veya
  doğrudan exe'nin üzerine) bırakırsınız. **Zip'i ve telefonu denetle** düğmesine basın; telefon yeniden başlamadan
  önce bir kez daha sorulur, veya
- terminalden: `raito-kernel-uploader.exe S20FE-OneUI9-1.0.1.zip` (pencere açılmaz, eskisi gibi çalışır)

Penceredeki her yazı sağ tıkla kopyalanır: yazının kendisi, seçili metin ya da sayfanın tamamı.

Uygulama sistemin dilini kullanır; `--lang en` gibi bir seçenekle başka dil verilebilir (İngilizce ve 16 dil). Günlük dosyası,
geliştirici okuyabilsin diye hep İngilizcedir. Arapça yoktur, çünkü pencere sağdan sola yazı çizemez; Windows konsolu da
Hintçe ve Tayca yerine İngilizce gösterir.

Stoktan gelen ve henüz özel recovery'si olmayan telefon için penceredeki **İlk kurulum rehberi** ya da
`raito-kernel-uploader guide --model SM-G780G`: o modelin adımlarını gösterir, recovery ve vbmeta dosyalarını Skyward
sürümünden indirip SHA-256 değerlerini denetler. Odin'i siz çalıştırırsınız.

Gönderimden sonra sonuç recovery'nin kendi kaydından okunur: yalnızca recovery başarıyı kaydettiyse "Kuruldu" denir, hata
varsa nedeni gösterilir. Güncellemede telefon, onayınızla Android'de başlatılır ve açıldığı doğrulanır (en fazla 15 dakika).
Zip'in kabul etmediği bir model, telefon yeniden başlamadan önce söylenir.

Pencere açılırken GitHub'da uygulamanın yeni sürümü olup olmadığına bakılır ve indirme sayfası gösterilir; kendiliğinden bir
şey indirilmez. `--no-update-check` bunu kapatır.

Pencereyi terminalden açmak için: `raito-kernel-uploader gui` (Windows, Linux ve macOS).

Telefonun durumu ve sağlık kontrolü için: `raito-kernel-uploader status`. Android'de açık telefonu okur, hiçbir şeyi
değiştirmez: eski firmware, çalışmayan ya da uymayan modem, başka bir sistemden kalan veri (Format Data yapılmadan
kurulum), Raito ROM'un olmayan kernel, kernel çökmesi ya da donması yüzünden yeniden başlama, açılıştan beri çökmeler,
depolama ve pil. Recovery'de verinin şifre anahtarını, yarım kalan kurulum ya da geri yüklemeyi, başarısız son kurulumu ve
yeniden başlamadan önceki çökmeyi okur. Pencere aynı bilgiyi ilk sayfasında,
telefonu beklerken gösterir.

Bir sorun olduğunda geliştiriciye gönderilecek günlük için: `raito-kernel-uploader log` ya da pencerede telefonun
altındaki **Günlüğü kaydet**. `logs/` klasörüne `raito-log-<tarih>.zip` yazar: sağlık kontrolü, logcat (çökmeler ve ANR'ler
dahil), bellek, işlemci, sıcaklık, grafik ve depolama durumu, uygulama listesi ve bu uygulamanın son kurulum günlükleri;
recovery'de onun günlüğü, son kurulum günlüğü ve kernel günlüğü. Seri numarası, IMEI, SIM numarası, e-posta, telefon
numarası, MAC ve IP adresleri ve Wi-Fi adları önce silinir; neyin silindiği zip'teki `README.txt`'de yazar. Hiçbir yere
bir şey gönderilmez, telefonda hiçbir şey değişmez. `--root` (pencerede **Root modüllerini günlüğe ekle** kutusu) root modüllerinin
listesini, sürümlerini, açık mı kapalı mı olduklarını ve kernel günlüğünü de ekler; telefondan root ister ve
varsayılan olarak kapalıdır. `--full` (pencerede **Tam hata raporu**) Android'in tam
`adb bugreport`'unu da kaydeder: 2-3 dakika sürer ve içindeki kişisel bilgiler silinmez.

`-Zip <dosya>` da çalışır. Seçenekler ve ayrıntılar için [README.md](README.md).

## Kurulumdan önce ne gerekir?

| Telefonda ne var | Stok firmware / Odin | Format Data |
|---|---|---|
| Raito ROM (herhangi bir sürüm) | gerekmez | **gerekmez**, uygulamalar ve veriler kalır |
| UN1CA veya başka bir ROM | gerekmez | **önce gerekir** |
| Stok One UI | yeniden kurulmaz; Odin yalnız recovery ve vbmeta için | **önce gerekir** |
| Çok eski firmware (ROM ne olursa olsun) | **önce güncel resmî firmware** | önce gerekir |

En düşük bootloader sürümü: SM-G780G (4G) için `G780GXXU3DVK5`, SM-G781B (5G) için `G781BXXU4GVK6`, SM-G7810 için `G7810ZCU3GVK7` / `G7810ZHU3GVK6`, SM-G781N için `G781NKSU3FVK6`. Sınırlar zip'in kendi
`updater-script`'inden okunur. Telefon recovery ya da sideload modundayken kurulu ROM okunamaz; uygulama tahmin etmez, sorar.
Önce yapılması gereken bir şey varsa telefona hiçbir şey göndermeden durur ve adımları gösterir.

## Geliştirme

```sh
cargo test                                              # birim + sahte adb ile uçtan uca testler
cargo build --release --target x86_64-pc-windows-gnu   # Linux'tan Windows exe (mingw-w64 gerekir)
```

Pencere (`src/gui.rs`, egui) ve konsol aynı kurulum akışının iki ön yüzüdür; `installer.rs` kullanıcıyla yalnızca
`ui.rs` içindeki `Frontend` trait'i üzerinden konuşur. Sahte adb: `examples/fake_adb.rs`.

`RAITO_UPLOADER_TIME_SCALE` ortam değişkeni yalnızca testlerde bekleme sürelerini kısaltır.

## Yol haritası

- ROM indirme (`download-rom`): GitHub Releases'tan son sürüm, devam ettirilebilir indirme, doğrulama ve kuruluma
  aktarma. Arayüz `src/rom.rs` içindeki `RomSource` trait'i.
- macOS USB tanılaması (IOKit), imzalı/notarize derlemeler.
- Linux için udev kuralını kurma önerisi.
- İmzalı Windows exe ve GitHub Releases'a ekleyen sürüm iş akışı.
- Pencerede sağdan sola yazı (Arapça çeviri için).
