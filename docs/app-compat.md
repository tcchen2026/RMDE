# Rust host application compatibility — H2

This historical report covers the Rust host on the test machine in October
2026. Application versions and desktop defaults may have changed since then.
The Lead fixed the Start Center → Writer theme finding
(W16). The Lead excludes entries hidden by the desktop catalogue, accepts
NetworkManager's account-permission exception, and allows appropriate keyboard
actions for apps without text fields (2026-10-29).

The table covers 67 installed app entries: the historical 63 (64 desktop entries,
including two for System Settings), plus zenity, uim-pref-qt5, eglgears and VS
Code. All are installed; nothing was installed for H2. The historical shim
result, 35/64 initial windows, is a different, startup-only test and is not
reported as a current pass count. `firefox` executes Firefox ESR; the tested
Fcitx Qt binary is also the configuration launcher's non-KDE target.

Current classification: **40 Text, 5 Action, 2 Conditional, 19 not offered,
and 1 approved permission exception**. Conditional
results do not establish that the unmodified default launcher works.

## Method and scope

Every desktop and app runs as bear over SSH, under the account lock, with a
private runtime and home. The reference viewer sends real clicks/keys and
decodes the host stream. A window event or changed-pixel count alone is not an
input pass: the cited captures were inspected. This does not test the native
viewer UI, real audio/scanner hardware, network configuration, IME composition,
or complete app functionality. Terminal commands and Run entries were not
executed. Settings/documents stay inside the private test profile.

Measured builds are d45402f and 9a01fb5 (B1). The current release host SHA-256 is
`791c8b0a48d358baa82cdd093c9e787c0bbc89f7eb9d24d3a813ac4d4447fb07`.
Builds/tests use cores 4–7, nice 19. Every run saves start/end uptime; sampled
one-minute loads stayed below four. Sources and binaries are frozen through
cleanup. All reported app runs stopped their private host successfully;
logs were collected and scratch removed before the lock was released.

**Text** means the main UI renders and a click plus a typed character visibly
changes the named control. **Action** uses the approved keyboard-action rule.
**Conditional** has input evidence but needs the stated launch/profile setup.
**Not offered in RMDE** follows the actual desktop-entry visibility fields
and `shell_catalog.rs`; these apps need no capture/input gate. **Open** is
not an acceptance pass. Exact-copy assertions supplement visual
checks where the widget supports them; AbiWord and XSane's empty copies remain
reported separately.

## Application table

Evidence is under `server/results/app-compat/` in the main workspace. The
batch column names its subdirectory; each contains `<launcher>/result.json`
and the inspected PNGs. Mozc's directory cases are named `mozc-legacy`
and `mozc-xdg`; GoldenDict's source comparison is in `h2-path/goldendict-xwd/`.
The KDE-only `systemsettings.desktop` is not offered; the same app's
`kdesystemsettings.desktop` is offered and supplies its single row below.
Visibility evidence is in `tmp/intern-h2/tmp/h2-desktop-visibility.json`.

| Launcher | Status | Observed input / limit | Evidence batch |
| --- | --- | --- | --- |
| thunar | Text | Location entry | `h2-editable/session-schema` |
| abiword | Text | Document; extra clipboard request returns empty | `h2-editable/session-schema` |
| kate | Text | Private document, line 2 | `h2-editable/session-schema` |
| kwrite | Text | Private document, line 2 | `h2-editable/session-schema` |
| zenity | Text | GTK 4 entry | `h2-editable/session-schema` |
| xfce4-terminal | Text | Shell prompt; not executed | `h2-editable/session-schema` |
| firefox | Text | Location entry; no keymap crash | `h2-editable/session-schema` |
| chromium | Text | Location entry | `h2-editable/session-schema` |
| lo-writer | Text | Document; direct launch has complete menus | `h2-editable/session-schema` |
| lo-calc | Text | Cell A1; complete menus | `h2-editable/session-schema` |
| lo-draw | Text | Text box; complete menus | `h2-editable/session-schema` |
| lo-math | Text | Formula editor/preview; complete menus | `h2-editable/session-schema` |
| vscode | Text | Private document; --skip-welcome | `h2-editable/session-schema` |
| kstars | Text | Find Object filter | `h2-final-input` |
| kolf | Text | New Game search | `h2-input` |
| uim-pref-qt5 | Text | Proxy hostname; not applied | `h2-input` |
| fcitx5-config-qt | Text | Search; private Fcitx service | `h2-input` |
| pavucontrol | Action | Private null sink: click sets 52%, Left changes to 51%; no hardware card | `h2-input` |
| eglgears | Action | Click focuses; twelve Left keys rotate the view 60 degrees | `h2-controls` |
| atril | Text | Generated one-page PDF and Find entry | `h2-final-input` |
| exfalso | Text | Generated silent WAV; Rename Files pattern | `h2-final-input` |
| quodlibet | Text | Library search | `h2-secondary` |
| kasumi | Text | Dictionary search | `h2-input` |
| thunar-bulk-rename | Text | Rename format; no files renamed | `h2-final-input` |
| thunar-settings | Text | Shortcut editor records X; private profile | `h2-final-input` |
| thunar-volman-settings | Text | Data-CD command entry; no device action | `h2-final-input` |
| uim-pref-gtk3 | Text | Proxy hostname; not applied | `h2-final-input` |
| xdot | Text | Search | `h2-final-input` |
| xfdesktop-settings | Not offered in RMDE | xfce-backdrop-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-session-settings | Not offered in RMDE | xfce-session-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-settings-manager | Not offered in RMDE | xfce-settings-manager.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-appearance-settings | Not offered in RMDE | xfce-ui-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfwm4-settings | Not offered in RMDE | xfce-wm-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfwm4-workspace-settings | Not offered in RMDE | xfce-workspaces-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-appfinder | Text | Search | `h2-input` |
| xfce4-run | Not offered in RMDE | xfce4-run.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-mime-settings | Not offered in RMDE | xfce4-mime-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-settings-editor | Not offered in RMDE | xfce4-settings-editor.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-terminal-settings | Text | Initial title entry | `h2-final-input` |
| ibus-setup | Text | Main preferences and font chooser search; private IBus service | `h2-controls` |
| system-config-printer | Text | Printer-list filter; no printer action | `h2-final-input` |
| systemsettings | Text | Search; installed settings-page list is empty | `h2-input` |
| lo-impress | Text | Slide title; complete menu bar | `h2-final-input` |
| dosbox | Text | Prompt echoes x; not executed; title bar/buttons render | `h2-input` |
| blender | Text | Full editor after 20-second settle; F3 search contains x | `h2-final-input` |
| xterm | Text | Shell prompt; not executed | `h2-input` |
| uxterm | Text | Shell prompt; not executed | `h2-input` |
| txiterm | Text | Shell prompt; not executed; installed Thai locale warning remains | `h2-input` |
| xsane | Text | Software-only SANE test:0; output path gains x; extra copy check is empty | `h2-final-input` |
| khelpcenter | Not offered in RMDE | org.kde.khelpcenter.desktop: OnlyShowIn=KDE; | `—` |
| xfwm4-tweaks-settings | Not offered in RMDE | xfce-wmtweaks-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-about | Not offered in RMDE | xfce4-about.desktop: OnlyShowIn=XFCE; | `—` |
| fcitx5-migrator | Action | Private Fcitx: click Back, Enter advances; no old data to migrate | `h2-last` |
| im-config | Action | Click opens choice dialog; Left visibly changes button focus; no settings applied | `h2-last` |
| xfce4-keyboard-settings | Not offered in RMDE | xfce-keyboard-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-mouse-settings | Not offered in RMDE | xfce-mouse-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-accessibility-settings | Not offered in RMDE | xfce4-accessibility-settings.desktop: OnlyShowIn=XFCE; | `—` |
| mozc-tool | Conditional | Either .mozc or .config/mozc must exist; each separate case types/copies x in Romaji cell | `h2-input-completion/mozc-{legacy,xdg}` |
| xfce4-display-settings | Not offered in RMDE | xfce-display-settings.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-notifyd-config | Not offered in RMDE | xfce4-notifyd-config.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-panel-preferences | Not offered in RMDE | panel-preferences.desktop: OnlyShowIn=XFCE; | `—` |
| xfce4-color-settings | Not offered in RMDE | xfce4-color-settings.desktop: OnlyShowIn=XFCE; | `—` |
| nm-connection-editor | Approved exception | List/new editor render; bear lacks edit permission; nothing saved | `h2-secondary` |
| lo-startcenter | Text | Start Center opens Writer and types x; its menu bar was blank under RMDE until W16 | `h2-final-input` |
| goldendict | Conditional | Explicit XCB: readable UI, visible x and exact copy pass; earlier glyph-box runs remain unexplained | `h2-finish` |
| kbd-layout-viewer5 | Action | Click focuses; Alt+F4 closes via host, app exits 0. Held x/Escape have no visible app action | `h2-last-two` |
| display-im7 | Text | Ctrl+O file selector moved into view; clicked filename contains x; no file opened | `h2-input-completion` |

## Defaults: ten-second app-side commit observations

The GSettings layer is already accepted. Both variants use identical launch
wrappers; only `GSETTINGS_SCHEMA_DIR` differs. Counts include all app Wayland
surfaces, including cursors. The parser matches the Rust backend's trace
syntax and saves interval byte offsets. These are single paired observations,
not a latency benchmark. Earlier all-zero counts from the wrong parser are
invalid and are not used.

| App | System schemas | Session schemas |
| --- | ---: | ---: |
| thunar | 17 | 0 |
| abiword | 17 | 17 |
| kate | 20 | 20 |
| kwrite | 19 | 20 |
| zenity | 291 | 0 |
| xfce4-terminal | 0 | 0 |
| firefox | 126 | 0 |
| chromium | 18 | 1 |
| lo-writer | 18 | 1 |
| lo-calc | 20 | 2 |
| lo-draw | 16 | 0 |
| lo-math | 0 | 0 |
| vscode | 54 | 53 |
| kstars | 119 | 121 |
| kolf | 667 | 666 |
| uim-pref-qt5 | 20 | 19 |
| fcitx5-config-qt | 20 | 20 |
| pavucontrol | 585 | 583 |
| eglgears | 100 | 100 |

The thirteen-app comparison is in `tmp/intern-h2/tmp/editable-app-validation/`
with archives `r3-e2e-xlpgmiyw` and `r3-e2e-xlau6pbq`. Its system-schema audit
failed on the then-unapproved FUSE child; its session-schema audit passed for
228 processes, but the extra AbiWord clipboard assertion failed. Those batch
statuses remain failures despite valid interval data and visible typed text.
The remaining six pairs are in `named-idle-validation/`, archive
`r3-e2e-q_cztd57`; their audit stopped after 40 processes when the helper exited
during inspection. The unchanged twelve app plans pass on retry after the
exit-race regression: 120 processes audited, all host stops/exits zero
(`named-idle-retry/`, `h2-named-retry/`). The table uses that successful retry.

Qt/KDE, AbiWord and VS Code retain their own blinking. Pavucontrol's software
sink meters and Kolf's animation remain active. GTK/LibreOffice reductions do
not imply that every toolkit observes GSettings. Already-running apps retain
loaded settings; live smoothing was explicitly dropped from H2.

## Remaining findings

- Writer launched directly showed menus in the thirteen-app comparison.
  Start Center → Writer instead leaves the menu bar blank under RMDE.
  `h2-controls/lo-startcenter/small-writer-shm-0.png` contains the same
  blank pixels in the app's mapped SHM buffer. `h2-path/lo-startcenter-adwaita/`
  shows all menus with only `GTK_THEME=Adwaita` changed. The missing menu is
  therefore present before host capture/delivery; this points to theme-dependent
  app rendering. **Fixed (W16, 2026-10-29):** LibreOffice styles its menu
  bar outside the window, so its items inherited no text colour; the theme
  now names it. The same check found LibreOffice's combo boxes squeezed by
  the general button width; `button.combo` now has the combo's own.
- The three Xfce utilities explicitly reject Wayland. Their actual text or
  checkbox inputs work with `GDK_BACKEND=x11 GTK_IM_MODULE=xim`. Selecting
  X11 alone asserts in the Wayland IM module. All three entries have
  `OnlyShowIn=XFCE` and are not offered in RMDE, resolving the launch-policy
  question under the Lead's scope rule. No per-app list or fallback was added.
- GoldenDict 25.06.0-2 crashes on Wayland, including with system fontconfig.
  Explicit XCB opens it. Two later runs are readable, and the last types/copies
  x; its XWD agrees with the decoded host image (`h2-finish/goldendict/`).
  Earlier captures have missing glyph boxes (also with system fontconfig);
  their cause is unresolved. Conditional support does not erase those failures.
- Mozc 2.29.5160.102+dfsg-1.4 exits before its window in an empty profile.
  Separate cases establish that either existing `.mozc` or `.config/mozc`
  suffices: both render and type/copy x in the actual Romaji editor. No host
  workaround was added (`h2-input-completion/mozc-{legacy,xdg}/`).
- AbiWord visibly types x but returns an empty reference-client clipboard
  reply. XSane also shows inserted x with an empty extra copy check. Neither
  is described as a clipboard pass. DOSBox's title bar and Firefox's keymap
  startup/input both work on the Rust host.

## Validation and evidence

The accepted defaults/repeat/cursor/popup checks passed **7/7** as bear;
the original validation logs are local test artifacts.
`make host-build test-tools` passes on 9a01fb5. The approved FUSE cleanup
predicate admits only exact argv, matching parent UIDs/loginuid and this run's
scratch portal path. It does not permit host/test desktops under another UID.
An exited-helper regression fails before moving the existing stat read ahead
of rejection; a live invalid helper still fails. All **5/5** runner guards
then pass as bear (`audit-race-{before,after}/`).

App probes run through `server/rdehost/tests/bear_tests.py exec` with
`/usr/bin/python3 -B tmp/h2-*-probe.py`; each frozen probe, manifest, command,
hash and cleanup result is saved in its validation directory under
`tmp/intern-h2/tmp/`. Logs are not aggregate acceptance passes merely because
the host stopped cleanly. Catalogue input retries fix verified missed control
coordinates; no failure is erased from the raw evidence. The initial catalogue
has 504 audited processes; the later input, secondary, focused, last, details,
controls and path batches audit 242, 245, 294, 132, 98, 92 and 76 respectively.
The path batch still fails the three unsupported default Xfce launches;
the subsequent scope ruling excludes those hidden entries from H2's gate.
Their historical failed results are preserved.

The final ImageMagick/Mozc batch passes, **18** processes audited; all three
host stops/exits are zero and scratch is removed (`input-completion-validation/`).
The preceding keyboard-viewer/ImageMagick batch passes its audit (**22**
processes), but ImageMagick's first unfocused field sends no text; the next
case clicks its inspected interior before typing. Keyboard-viewer exits 0
after Alt+F4; that verifies the host close action, not a text-input widget.

Gears' arrow action is defined by its [upstream handler](https://raw.githubusercontent.com/mirror/mesa-demos/mesa-demos-9.0.0/src/egl/opengl/eglgears.c).
The captured view turns from facing the viewer to an edge-on view; animation
alone was not counted as input evidence.
