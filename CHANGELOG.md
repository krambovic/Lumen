## Desktop v3.0.0

Lumen for Windows has been rebuilt in Rust. The installer and portable edition both open existing 2.1.4 profiles, including profiles protected by Windows DPAPI or a passphrase. You can keep your servers, subscriptions and settings without importing them again.

### Windows client and profiles

* Rebuilt the dashboard, server manager, routing, configuration editors, traffic history, logs, settings and onboarding in egui. The packaged client runs without Python or Qt. Xray and sing-box Extended remain the network engines.
* Made profile saves recoverable after an interrupted write. Lumen checks protected snapshots before rotating backups and activates an imported profile only after it has been saved successfully.
* Profile restores now validate the backup and preserve DNS settings, custom configurations and templates. Backup export uses the latest saved state and lets you choose how to protect it.
* Added checks for files copied during profile migration. Damaged history files are kept aside for recovery.

### Connections and routing

* **If regional routing files are missing or damaged, Lumen warns you and sends all traffic through the VPN for that connection.** Your saved routing preset stays in place. Restore the files and reconnect to use it again.
* Both engines use installed regional rules. The China preset includes offline routing data.
* Fixed sing-box startup for VLESS servers using `xtls-rprx-vision-udp443`. Lumen translates the flow for sing-box and connection tests without rewriting the saved server. Updated REALITY compatibility.
* Restored system proxy and Firefox settings handling for sing-box connections. Improved recovery when another app changes the proxy or only part of the browser settings can be restored.
* Lumen remembers the TUN preference across launches. Connection checks, automatic server switching and live selector changes now run in the Rust client.
* Windows closes managed network engines when Lumen exits, including after an unexpected shutdown. Lumen and the primary engines run at high priority. Compatible bundled engines use the Lumen Task Manager group with separate sing-box and Xray descriptions.
* Added a specific message when another sing-box instance holds the cache file, so a startup timeout is easier to diagnose.

### Subscriptions and servers

* Fixed direct subscription imports and refreshes with TUN on or off. Lumen checks the active route before requesting a physical gateway and resumes scheduled refreshes after profile load or an interval change.
* Refreshes preserve usage and expiry information even when the provider reports an unchanged server list. Changing import filters triggers a fresh evaluation of the subscription.
* Automatic selector configurations stay marked as Auto after import and reload, including when Shadowsocks is the first outbound.
* Deleting a group or subscription returns you to the previous available group or selects another remaining one. Expired subscriptions can be removed directly from the server list.
* Restored Ctrl+C and Ctrl+V on the Servers page, including multi-line imports. Text fields keep their own clipboard shortcuts. Fixed drag selection, the server inspector and configuration drops into elevated windows.

### Measurements and traffic

* Ping and speed checks use live tunnel state during connection changes. Direct tests avoid measuring a node through the active VPN and reject synthetic addresses when a direct route cannot be established.
* Fixed speed tests getting stuck at 20 percent. Preserved HTTP latency and AmneziaWG 3.x probe support.
* Session totals now include Xray TUN traffic. The sing-box collector reads chunked responses and counts new connections from their first byte. Bundled worker traffic is tracked separately from the interface.

### Updates and reliability

* Portable updates verify downloaded components, stage replacements and support rollback. Updates preserve independently maintained engines and handle short Windows temporary paths.
* Combined engine update controls and corrected release channels. Fixed a pause on the first visit to Updates.
* Reduced repeated work during startup, connection changes and server list rendering. Reduced memory used by fonts, translations and onboarding graphics.
* Fixed startup in the system tray, window restoration and delays when exiting from the tray. Clicking the tray notification opens Lumen.
* Improved diagnostic exports, preserved prerelease version numbers in reports and reduced repetitive engine logs. Rejected edits stay available in both JSON editors for correction.

### Interface and smaller fixes

* Restored horizontal scrolling on the dashboard server list. Improved mouse-wheel scrolling, dropdowns, drag selection and popup positioning.
* Updated filled Fluent icons, button alignment, emoji and flag placement. Added padding to application and address rows and made the New Group button span the list.
* Refined notifications, tray menus, dialogs, tooltips, text rendering, window transitions and the Windows 11 Mica background.
* Added automated comparisons with the previous Windows client for link parsing, server editing and generated configurations. Local Cargo builds now find the Windows engines and assets automatically.

Full Changelog: https://github.com/krambovic/Lumen/compare/v2.1.4...v3.0.0

## Android v1.5.2

* fix: preserve the selected ping method when subscriptions refresh instead of resetting it to TCPing
* fix: restore Happ crypt2/crypt3 decryption keys and support both Base64 alphabets for Incy subscriptions
* fix: accept encrypted subscription URLs when adding or editing subscriptions and ignore Unicode clipboard markers
* fix: import Desktop `xray_config` profiles with their real protocol, address, credentials and description, and recover previously stored wrappers
* fix: use Xray in Hybrid mode for REALITY/XHTTP and REALITY/Firefox profiles, preserving stream-up, Vision and authentication settings
* fix: accept the current Xray REALITY public-key alias when converting configurations to sing-box

Full Changelog: https://github.com/krambovic/Lumen/compare/android-v1.5.1...android-v1.5.2

## Desktop v2.1.4

* Fixed garbled Cyrillic text in subscription titles and information banners caused by UTF-8 HTTP headers being read as Latin-1 ([#19](https://github.com/krambovic/Lumen/issues/19)). Previously saved banner text is repaired when displayed.
* Restored useful redacted settings and routing details in diagnostic archives; added system and engine versions and optional network checks.
* Restored installation IDs in heartbeats, error reports and diagnostic archives, and added a configured proxy fallback for connection failures.
* Fixed HTTP GET and ICMP latency checks, including server-closed HTTP connections, independent test targets and transport startup retries.
* Fixed AWG 3.0/3.1 HTTP probes, preserved RandomTrailers and DisableCookies during import, and avoided duplicate WireGuard sessions when testing the active connection.

Full Changelog: https://github.com/krambovic/Lumen/compare/v2.1.3...v2.1.4

## Android v1.5.1

* feat: add Xray as an optional companion core, following Lumen Desktop's hybrid approach — Hybrid automatically uses it for settings sing-box cannot handle, with Singbox and Xray modes available in Settings
* fix: preserve advanced VLESS encryption, REALITY verification, XHTTP and fragmentation settings when importing subscriptions and passing configurations to Xray
* feat: show group ping progress in the Servers dock label, such as `2/46`, and restore the tab name shortly after completion
* feat: add a compact current-connection ping control to every dashboard layout
* fix: honor the configured ping concurrency instead of limiting HTTP checks to two workers — the default is 16
* fix: prevent group ping checks from getting stuck, improve cancellation and restart, and stop outstanding checks when connecting to a server
* perf: reduce battery use by removing continuous decorative animations and slowing traffic polling while the app is in the background or the screen is off
* fix: improve OpenVPN configuration compatibility, encrypted private-key handling, credential saving and startup error reporting
* fix: repair WireGuard link parsing and improve QR scanning, including private keys containing `/` or `+`
* fix: improve text and button contrast across themes and keep settings readable with large fonts and unusual display scaling
* feat: add adjustable navigation dock sizes with layouts bounded by the available screen width
* feat: add `.lumen` profile export with encryption for specific recipients or password-based delivery, optional editing and export restrictions, expiration and network access conditions

Full Changelog: https://github.com/krambovic/Lumen/compare/android-v1.5.0...android-v1.5.1

## Desktop v2.1.3

* Fixed clipboard subscription import, Dobry VPN auto-selection groups and server switching.
* Made HTTP GET the default latency method and excluded connection handshakes from warmed dashboard measurements.
* Updated sing-box extended to 2.7.3 on Desktop and Android, retaining Lumen MASQUE support; bundled droute 2.2.1 and restored online updates.
* Fixed false conflicts with Lumen-owned cores, Firefox proxy restoration, server-list updates and ping tooltips.
* Added a light rounded desktop icon and made the Desktop updater skip Android and incompatible releases.

Full Changelog: https://github.com/krambovic/Lumen/compare/v2.1.2...v2.1.3

## Desktop v2.1.2

* Fixed TUN traffic after switching between Xray and sing-box extended.

Full Changelog: https://github.com/krambovic/Lumen/compare/v2.1.1...v2.1.2

## What's Changed

* feat: implement Material 3 Expressive floating navigation dock with fluid spring-physics tab switching animations
* feat: add interactive drag-to-connect slider bar with dynamic wavy progress and real-time state feedback
* feat: add modular and customizable settings tiles hub with drag-and-drop ordering and multi-size tile layouts
* feat: add native MASQUE tunnel support with custom sing-box extended patches for censorship evasion
* feat: add built-in Cloudflare WARP profile generation supporting WireGuard, AmneziaWG, and MASQUE endpoints
* feat: add adaptive network profile for Iran with secure DoH resolvers (Cloudflare, Google, Quad9), HTTPS transport, and parallel queries
* feat: bundle offline Iranian geo-resources (`geoip-ir.srs` and `geosite-ir.srs`) for instant out-of-the-box rule matching
* feat: support inbound SOCKS5 and HTTP proxy listener with custom username and password authentication for LAN sharing
* feat: add Network Info inspection screen detailing public IP, ISP, ASN, location, and VPN leak status
* feat: add dynamic launcher icon switcher with System, Light, and Dark variants
* feat: implement high refresh rate display policy unlocking 90Hz, 120Hz, and 144Hz panels without resolution downscaling
* feat: introduce Material You dynamic color theming, AMOLED pure black, and custom accent palette options
* feat: add layout switcher between Compact and Detailed server cards with instant search and filter controls
* feat: add visual node editor modal supporting manual parameter configuration for VLESS, VMess, Trojan, SS, AWG, and MASQUE
* feat: integrate in-app camera QR scanner with flashlight support and fast on-device QR code generator
* feat: parse and display subscription metadata, traffic usage quotas, and expiry dates from provider response headers
* feat: add scheduled subscription auto-updates with custom intervals and regex node filtering
* feat: add granular reset controls to safely restore preferences, clear server database, or reset tile layouts
* fix: resolve cyclic back-gesture loop by unwinding tab history naturally and exiting only from the Home screen
* fix: enable true edge-to-edge rendering with transparent status and navigation bars and disabled contrast enforcement on Android 10+
* fix: center the 'L' logo mark and scale within the Android 12+ circular safe zone to eliminate corner clipping
* fix: implement multi-target HTTP latency probing with fallback endpoints and extended timeouts for filtered networks
* fix: protect against DNS poisoning and MITM on proxy endpoints via Server Address Pinning
* fix: patch sing-box extended to prevent nil interface-monitor crashes during network transitions
* fix: preserve selected split-tunneling apps and improve auto-selection for common messengers and browsers
* fix: ensure reliable tunnel reconnection and socket cleanup when switching between Wi-Fi and mobile data
* fix: validate proxy credentials and configuration bounds before starting the core to prevent silent startup failures
* perf: configure comprehensive R8 code and resource shrinking, reducing per-ABI release APK sizes from 105 MB to ~37 MB
* perf: optimize sing-box extended memory usage and JNI buffer lifecycle during high-throughput transfers
* perf: apply immutable UI models and state hoisting across Compose screens to prevent redundant recompositions

Full Changelog: https://github.com/krambovic/Lumen/compare/android-v1.2.1...android-v1.5.0
