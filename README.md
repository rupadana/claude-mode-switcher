# Claude Mode Switcher

Pindah Claude Desktop antara mode **Subscription** (claude.ai) dan **Gateway** (third-party inference), sekaligus sync riwayat sesi Code ke dua arah.

## Cara kerja

- Mode disimpan di `deploymentMode` (`"1p"` / `"3p"`) dalam `claude_desktop_config.json` di folder data Claude-3p. Pindah mode = tutup Claude → sync → tulis nilai → buka Claude.
- Sync hanya menyalin file `local_*.json` (daftar sesi). Transkrip di `~/.claude/projects` sudah dipakai bersama.
  - Yang lebih baru (`lastActivityAt`) menang.
  - Penghapusan tidak ikut disinkronkan.
  - Sesi milik akun claude.ai lain tidak disalin.
  - Field khusus akun claude.ai dibuang saat menyalin ke gateway.
- Sync manual hanya jalan saat Claude tertutup, karena Claude menimpa file sesinya sendiri.

| | Subscription | Gateway |
|---|---|---|
| macOS | `~/Library/Application Support/Claude` | `~/Library/Application Support/Claude-3p` |
| Windows | `%APPDATA%\Claude` | `%LOCALAPPDATA%\Claude-3p` |

Instalasi MSIX (Microsoft Store) di Windows juga dicari di `%LOCALAPPDATA%\Packages\<paket>\LocalCache\...`.

## Konfigurasi gateway

Isi URL dan API key statis di form aplikasi, lalu klik **Simpan**. Aplikasi menulis `configLibrary/<appliedId>.json` di folder Claude-3p dengan format yang sama seperti jendela setup Claude: `inferenceProvider: gateway`, `inferenceCredentialKind: static`, auth `bearer`.

- Key disimpan sebagai teks dengan izin file 0600. Claude mengenkripsinya ke Keychain saat menyimpan konfigurasi berikutnya.
- Jangan kembali ke Subscription lewat layar sign-in Claude, karena itu mengosongkan konfigurasi gateway. Pakai tombol di aplikasi ini.

## Download

Ambil installer di halaman [Releases](https://github.com/rupadana/claude-mode-switcher/releases):

- **Windows:** `*_x64-setup.exe`
- **macOS:** `*_universal.dmg`. Aplikasi ini belum ditandatangani. Saat pertama dibuka, klik kanan → Open, atau jalankan `xattr -cr "/Applications/Claude Mode Switcher.app"`.

Rilis baru dibuat otomatis oleh GitHub Actions setiap ada tag `v*` yang di-push. Tag harus sama dengan `version` di `src-tauri/tauri.conf.json`.

## Pemasangan dan pengaturan lewat terminal

Semua langkah bisa dijalankan tanpa klik, misalnya oleh AI di laptop lain.

macOS:

```bash
curl -L -o /tmp/cms.dmg "$(curl -s https://api.github.com/repos/rupadana/claude-mode-switcher/releases/latest | grep -o 'https://[^"]*universal.dmg')"
MNT=$(hdiutil attach -nobrowse /tmp/cms.dmg | tail -1 | cut -f3)
cp -R "$MNT/Claude Mode Switcher.app" /Applications/ && hdiutil detach "$MNT"
CMS="/Applications/Claude Mode Switcher.app/Contents/MacOS/claude-mode-switcher"
```

Windows (PowerShell):

```powershell
$url = (irm https://api.github.com/repos/rupadana/claude-mode-switcher/releases/latest).assets.browser_download_url | ? { $_ -like '*-setup.exe' }
iwr $url -OutFile $env:TEMP\cms-setup.exe
Start-Process $env:TEMP\cms-setup.exe -ArgumentList '/S' -Wait
$CMS = "$env:LOCALAPPDATA\Claude Mode Switcher\claude-mode-switcher.exe"
```

Perintah (di Windows: `& $CMS ... | Out-String` supaya output tampil dan PowerShell menunggu):

```
$CMS set-gateway --url <URL> --key <API_KEY>
$CMS dev-mode on
$CMS switch gateway        # atau: switch subscription
$CMS status                # JSON
$CMS sync [--dry-run]
```

Tanpa argumen, aplikasi membuka jendela seperti biasa.

## Build

Butuh Rust dan Node.js. Di Windows juga butuh Visual Studio Build Tools (C++); WebView2 sudah bawaan Windows 10/11.

```bash
npm install
npm run tauri build
```

- macOS: `src-tauri/target/release/bundle/macos/Claude Mode Switcher.app`
- Windows: installer `.msi` / `-setup.exe` di `src-tauri\target\release\bundle\`

Tes: `cd src-tauri && cargo test`. Dry run di data asli: `cargo test -- --ignored --nocapture`.
