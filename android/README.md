# Z Deck Android

Banyak akun Muse dalam satu aplikasi HP. Halaman muse.ai asli
tiap akun tampil di dalam aplikasi (bukan chat buatan sendiri),
bar atas gelap berisi ikon hamburger, nama akun aktif, dan status
VPN terhubung hijau di kanan; hamburger membuka sidebar daftar
akun buat gonta-ganti tanpa login ulang; di bawah ada tombol
navigasi <, >, Muat ulang, Beranda. Sesi tiap akun
kepisah total lewat profil WebView AndroidX, pengaturan satu panel
terpusat, tanpa grup chat.

## VPN: batas jujur Android

Di Mac tiap akun tunnel-nya jalan barengan. Di Android proxy
WebView berlaku se-proses, jadi rute VPN mengikuti akun yang sedang
dibuka: buka Zoe, rute Singapura dipakai; pindah ke Luca, rute
diganti Amerika sebelum halamannya dimuat. Akun yang tidak dibuka
ditahan, tidak bocor ke IP asli. Fail-closed tetap: mode WireGuard
dibuka hanya setelah tunnel hidup dan IP keluar terbukti beda dari
IP langsung.

Mesin tunnelnya wireproxy (userspace WireGuard) yang dibundel CI
sebagai `jniLibs/arm64-v8a/libwireproxy.so` dari rilis resmi
linux_arm64 yang SHA-256-nya dipin; binary tidak pernah masuk git.
APK khusus arm64.

## Login Gmail: risiko terbesar

Google memblokir login OAuth di WebView tertanam
(`disallowed_useragent`). Login dicoba di halaman Muse asli di
dalam aplikasi; user-agent tidak diganti buat mengelabui Google.
Baru terbukti di HP pemilik setelah APK terpasang.

## Build

GitHub Actions (`.github/workflows/build-android.yml`) membangun
APK rilis dan menerbitkannya sebagai GitHub Release
`android-build-<run>` dengan nama `Z-Deck-Android-0.1.<run>.apk`,
bisa diunduh langsung tanpa login. Pemilik tidak perlu npm/Gradle.
APK bukan dari Play Store: Android minta izin install aplikasi
tidak dikenal sekali. Kunci tanda tangan dibuat sekali di CI dan
disimpan di cache Actions supaya update bisa menimpa tanpa
uninstall selama cache-nya masih ada.
