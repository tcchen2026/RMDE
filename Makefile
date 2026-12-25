# Python is used only by development and reference test tools.
PYTHON ?= /usr/bin/python3
RDEHOST := $(CURDIR)/server/rdehost/target/release/rdehost
RDECLIENT := $(CURDIR)/clients/desktop/target/release/rdeclient
LINUX_CLIENT := clients/desktop/target/x86_64-unknown-linux-gnu/release/rdeclient
FONTS_VENV := $(CURDIR)/tmp/fonts-build/venv
STRIKE := $(CURDIR)/build/fonts/rmde-mono-14.rdf
ICONS := $(CURDIR)/build/icons.json
export RMDE_BUILD := $(shell git log -1 --format=%ct 2>/dev/null || echo 0)
export RMDE_REVISION := $(shell git rev-parse --short=12 HEAD 2>/dev/null || echo dev)

.DEFAULT_GOAL := help
.PHONY: client-ime-test appimage deb linux-client client-macos client-macos-check client-payload vp8-test
.PHONY: help build fonts doctor test test-tools reference-test check-python start status stop stop-python snapshot view apple-test apple-build apple-check client-build client-test client-windows client-wine-test windows-gui-test kit-test host-build host-static host-static-test host-test e2e gui-test netsim-test experience

help:
	@printf '%s\n' \
	  'make build          Build rdehost, rdeclient and test tools' \
	  'make appimage       Build the x86-64 Linux release in build/linux' \
	  'make deb            Build an optional local amd64 Debian package in build/deb' \
	  'make fonts          Build RMDE Mono into build/fonts (downloads pinned sources)' \
	  'make doctor         Show Rust and native library versions' \
	  'make test           Run host, client and reference tests' \
	  'make vp8-test       Compare reassembled VP8 with the FFmpeg decoder' \
	  'make start          Start or reuse the current UID Rust desktop' \
	  'make status         Inspect the current UID Rust desktop' \
	  'make snapshot       Use rdeclient to save build/desktop.png' \
	  '                    SNAPSHOT_ARGS=--force replaces an attached viewer' \
	  'make view           Open the local rdeclient window' \
	  'make stop           Stop the Rust desktop and its applications' \
	  'make stop-python    End the retired Python desktop before migration' \
	  'make client-build   Build the Rust desktop client' \
	  'make client-test    Run core, transport and control tests' \
	  'make client-windows Build the Windows x64 client and ZIP in build/windows' \
	  'make client-macos   Build the universal RMDE.app ZIP in build/macos' \
	  'make client-macos-check Check the Rust client for Apple silicon and Intel' \
	  'make client-wine-test Run Windows app and control tests under Wine' \
	  'make windows-gui-test Run Windows GUI checks under Wine and Xvfb (no account)' \
	  'make gui-test       Run GTK window tests under Xvfb (uses bear)' \
	  'make client-ime-test Run real Pinyin and Hangul under private Xvfb/D-Bus (no account)' \
	  'make host-test      Run host and native Wayland tests' \
	  'make host-build     Build the Rust host' \
	  'make host-static    Build the static x64, ARMv6 and ARM64 hosts' \
	  'make host-static-test Run static unit tests and the QEMU session' \
	  'make e2e            Run real SSH acceptance against bear' \
	  'make netsim-test    Check the local network simulator' \
	  'make experience     Measure the weak-network baseline (uses bear)' \
	  'make apple-test     Run Swift tests (requires Swift and libssh2)' \
	  'make apple-build    Build the Swift package in release mode' \
	  'make apple-check    Run Xcode checks (requires macOS and XCFramework)'

build: host-build client-build test-tools

# Cross-platform release jobs reuse all three Linux servers from this commit.
ifeq ($(RMDE_PREBUILT),1)
client-payload:
	$(PYTHON) -B clients/desktop/tests/check_package.py payload
else
client-payload: host-static
	TMPDIR="$(CURDIR)/tmp" sh server/deploy/client-payload.sh
	$(PYTHON) -B clients/desktop/tests/check_package.py payload
endif

client-build client-test client-ime-test client-windows client-macos client-macos-check linux-client: client-payload

linux-client:
	TMPDIR="$(CURDIR)/tmp" sh server/deploy/build-linux.sh "$(LINUX_CLIENT)"

appimage deb: linux-client
	TMPDIR="$(CURDIR)/tmp" sh server/deploy/build-$@.sh "$(LINUX_CLIENT)"

fonts: $(STRIKE)

$(STRIKE): fonts/build.py fonts/requirements.txt
	mkdir -p tmp
	test -x $(FONTS_VENV)/bin/python || $(PYTHON) -m venv $(FONTS_VENV)
	$(FONTS_VENV)/bin/pip install -q -r fonts/requirements.txt
	TMPDIR="$(CURDIR)/tmp" $(FONTS_VENV)/bin/python -B fonts/build.py

test-tools: $(ICONS)
	mkdir -p tmp
	$(MAKE) -C server test-build reference-build

# The icons as the reference painter reads them.
$(ICONS): $(STRIKE) draw/examples/icons.rs $(wildcard draw/src/*.rs)
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo run -q --manifest-path draw/Cargo.toml --example icons > $@.new
	mv $@.new $@

doctor:
	rustc --version
	cargo --version
	pkg-config --modversion wayland-client xkbcommon gtk4

test: build host-test client-test kit-test reference-test

reference-test: build
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B -m unittest discover -s server/tests/reference -t server/tests -v
	cd clients/desktop/tests && TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B -m unittest -v test_draw_reference test_capture

check-python:
	$(PYTHON) -B server/tools/stop_python_host.py --check

start: check-python host-build test-tools
	$(RDEHOST) start

status: host-build
	$(RDEHOST) status

stop: host-build
	$(RDEHOST) stop

stop-python:
	$(PYTHON) -B server/tools/stop_python_host.py

snapshot: check-python build
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B server/tools/snapshot.py $(SNAPSHOT_ARGS)

view: check-python build
	$(RDECLIENT) --window --ssh-program "$(CURDIR)/server/tools/local_transport.sh" localhost

apple-test:
	cd clients/apple && swift test

apple-build:
	cd clients/apple && swift build -c release

apple-check:
	clients/apple/tools/check_apple.sh

client-build: $(STRIKE)
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo build --manifest-path clients/desktop/Cargo.toml --release -p rdeclient

client-test: $(STRIKE)
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo test --locked --manifest-path clients/desktop/Cargo.toml --workspace

client-ime-test: $(STRIKE)
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo build --manifest-path clients/desktop/Cargo.toml --release -p rdeclient -p rdcore --bins
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B clients/desktop/tests/gui_ime.py

MAC_TARGETS := --target aarch64-apple-darwin --target x86_64-apple-darwin
client-macos client-macos-check: export MACOSX_DEPLOYMENT_TARGET=13.0
client-macos client-macos-check: export TMPDIR=$(CURDIR)/tmp

client-macos-check:
	mkdir -p tmp
	RMDE_CHECK_ONLY=1 cargo check --locked --manifest-path clients/desktop/Cargo.toml --workspace --all-targets $(MAC_TARGETS)

client-macos:
	mkdir -p tmp
	cargo build --locked --release --manifest-path clients/desktop/Cargo.toml -p rdeclient $(MAC_TARGETS)
	sh clients/desktop/app/macos/package.sh

client-windows:
	mkdir -p tmp build/windows
	TMPDIR="$(CURDIR)/tmp" cargo build --locked --manifest-path clients/desktop/Cargo.toml --release --target x86_64-pc-windows-gnu -p rdeclient -p rdcore --bins
	install -m755 clients/desktop/target/x86_64-pc-windows-gnu/release/rdeclient.exe build/windows/rmde-client.exe
	$(PYTHON) -B clients/desktop/tests/gui_wine.py --check-imports build/windows/rmde-client.exe
	$(PYTHON) -B -m zipfile -c build/windows/rmde-client-windows-x64.zip build/windows/rmde-client.exe clients/desktop/app/windows/README.txt LICENSE build/payload/NOTICE

# Wine maps file ACLs to chmod and cannot deliver this headless console event.
# Keep both tests enabled on real Windows; these are the only Wine exclusions.
client-wine-test: client-windows
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B clients/desktop/tests/gui_wine.py --unit-tests \
	  --skip windows_platform::tests::files_and_settings_directory_exclude_inherited_access \
	  --skip console_break_removes_control_file_and_exits

windows-gui-test: client-windows
	TMPDIR="$(CURDIR)/tmp" xvfb-run -a -s "-screen 0 1920x1200x24" $(PYTHON) -B clients/desktop/tests/gui_wine.py

vp8-test:
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo test --manifest-path vp8/Cargo.toml --test codec -- --include-ignored

# The wire format, VP8, the drawing library, the UI kit and the built-in apps:
# host-test runs only rdehost's own tests.
kit-test: $(STRIKE)
	mkdir -p tmp
	for crate in proto vp8 draw server/rdui server/rdapps; do \
		TMPDIR="$(CURDIR)/tmp" cargo test --manifest-path $$crate/Cargo.toml || exit 1; \
	done

host-build: $(STRIKE)
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo build --manifest-path server/rdehost/Cargo.toml --release

host-static: $(STRIKE)
	server/rdehost/build-static.sh

host-static-test: client-build
	server/rdehost/build-static.sh test

host-test: build
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -O -B server/rdehost/tests/test_account_guards.py
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B server/rdehost/tests/bear_tests.py cargo --manifest-path server/rdehost/Cargo.toml
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B server/rdehost/tests/bear_tests.py exec $(PYTHON) -B server/rdehost/tests/snapshot.py
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B server/rdehost/tests/bear_tests.py exec $(PYTHON) -O -B server/rdehost/tests/test_bear_tests.py

e2e: build host-static
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B clients/desktop/tests/e2e_ssh.py

netsim-test: test-tools
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B -m unittest discover -s clients/desktop/tests -p test_experience.py -v
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B clients/desktop/tests/netsim.py --self-test

experience: build host-static
	TMPDIR="$(CURDIR)/tmp" $(PYTHON) -B clients/desktop/tests/experience.py $(EXPERIENCE_ARGS)

# Keep Xvfb available between short-lived GTK clients, including askpass.
gui-test: build host-static
	mkdir -p tmp
	TMPDIR="$(CURDIR)/tmp" cargo build --manifest-path clients/desktop/Cargo.toml --release -p rdeclient -p rdcore --bins
	TMPDIR="$(CURDIR)/tmp" GDK_BACKEND=x11 GTK_A11Y=none xvfb-run -a -s "-noreset -screen 0 1920x1200x24" $(PYTHON) -B clients/desktop/tests/gui_ui.py
	TMPDIR="$(CURDIR)/tmp" GDK_BACKEND=x11 GTK_A11Y=none xvfb-run -a -s "-noreset -screen 0 1920x1200x24" $(PYTHON) -B clients/desktop/tests/gui_xvfb.py
