# Z Deck Android

Banyak akun Muse dalam satu aplikasi HP. Halaman muse.ai asli
tiap akun tampil di dalam aplikasi (bukan chat buatan sendiri),
bar atas gelap berisi ikon hamburger, nama akun aktif, dan status
VPN terhubung hijau di kanan. Hamburger membuka sidebar: daftar
akun buat gonta-ganti tanpa login ulang, lalu pengaturan konsep
Muse Deck — Jalur internet (status VPN, IP keluar, nama profil,
saklar VPN, Impor file .conf, Kelola profil VPN), lalu Pengaturan:
Privasi, Tes kebocoran, Bahasa, Pembaruan, Diagnostik, Unduhan,
Notifikasi, Ulangi tour. Tanpa navigasi bawah, tanpa grup chat.
Sesi tiap akun kepisah total lewat profil WebView AndroidX.

## VPN: satu buat seluruh aplikasi

Settingan tidak satu-satu per user. Satu VPN sistem Android buat
seluruh aplikasi: semua akun lewat jalur VPN yang sama, profil
`.conf` dipilih sekali di sidebar. Mesinnya library resmi
WireGuard (GoBackend di belakang VpnService), jalur yang sama
dengan Muse Deck dan terbukti nyambung di HP pemilik. Hanya
trafik Z Deck yang masuk tunnel (`IncludedApplications` package
sendiri disuntikkan aplikasi, file impor tidak bisa menentukan
aplikasi lain); aplikasi lain di HP tetap IP aslinya. Android
hanya mengizinkan satu VPN aktif, jadi VPN ini menggantikan VPN
aplikasi lain selama menyala, dan Android minta izin VPN sekali
saat pertama dinyalakan.

Fail-closed tetap: selama VPN menyala tapi IP keluar belum
terbukti beda dari IP langsung, halaman akun ditahan dan tidak
dibuka lewat IP asli. Tunnel putus di tengah jalan juga langsung
menahan akun.

Catatan: mesin wireproxy versi sebelumnya berhenti langsung di
Android karena binary linux_arm64 resminya bukan PIE dan Android
menolak menjalankannya; itu sebabnya mesinnya diganti VPN sistem.
Workflow build masih membundel binary itu (tidak dipakai) sampai
file workflow bisa diedit lewat browser.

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
