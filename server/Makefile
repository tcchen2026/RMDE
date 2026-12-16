# SPDX-License-Identifier: Apache-2.0
CC ?= cc
CFLAGS ?= -O2 -g -Wall -Wextra -Wno-misleading-indentation
GTK_LIBS = -Wl,-l:libgtk-3.so.0 -Wl,-l:libgobject-2.0.so.0 -Wl,-l:libglib-2.0.so.0
GTK4_LIBS = -Wl,-l:libgtk-4.so.1 -Wl,-l:libgobject-2.0.so.0 -Wl,-l:libglib-2.0.so.0

.PHONY: all test-build reference-build clean
all: test-build reference-build
build:
	mkdir -p $@
test-build: build/gtk-client build/gtk-multi build/gtk-eight build/storm build/gtk4-entry build/capture-client build/wayland-client build/gtk-churn
build/gtk-client: examples/gtk_client.c | build
	$(CC) $(CFLAGS) $< $(GTK_LIBS) -o $@
build/gtk-multi: examples/gtk_multi.c | build
	$(CC) $(CFLAGS) $< $(GTK_LIBS) -o $@
build/gtk-eight: examples/gtk_eight.c | build
	$(CC) $(CFLAGS) $< $(GTK_LIBS) -o $@
build/gtk4-entry: examples/gtk4_entry.c | build
	$(CC) $(CFLAGS) $< $(GTK4_LIBS) -o $@
build/storm: examples/storm.c | build
	$(CC) $(CFLAGS) $< $(GTK_LIBS) -Wl,-l:libcairo.so.2 -o $@
build/gtk-churn: rdehost/tests/gtk_churn.c | build
	$(CC) $(CFLAGS) $< $(GTK_LIBS) -o $@
build/xdg-shell-client.h: /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml | build
	wayland-scanner client-header $< $@
build/xdg-shell.c: /usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml | build
	wayland-scanner private-code $< $@
define wayland_protocol
build/$(1)-client.h: /usr/share/wayland-protocols/unstable/$(1)/$(1)-unstable-v1.xml | build
	wayland-scanner client-header $$< $$@
build/$(1)-protocol.c: /usr/share/wayland-protocols/unstable/$(1)/$(1)-unstable-v1.xml | build
	wayland-scanner private-code $$< $$@
endef
build/capture-client: rdehost/tests/capture_client.c build/xdg-shell.c build/xdg-shell-client.h
	$(CC) $(CFLAGS) -Werror $< build/xdg-shell.c -Ibuild $(shell pkg-config --cflags --libs wayland-client) -o $@
WAYLAND_PROTOCOLS = pointer-constraints relative-pointer xdg-output
$(foreach protocol,$(WAYLAND_PROTOCOLS),$(eval $(call wayland_protocol,$(protocol))))
WAYLAND_HEADERS = $(addprefix build/,$(addsuffix -client.h,$(WAYLAND_PROTOCOLS)))
WAYLAND_SOURCES = $(addprefix build/,$(addsuffix -protocol.c,$(WAYLAND_PROTOCOLS)))
build/cursor-shape-client.h: /usr/share/wayland-protocols/staging/cursor-shape/cursor-shape-v1.xml | build
	wayland-scanner client-header $< $@
build/cursor-shape-protocol.c: /usr/share/wayland-protocols/staging/cursor-shape/cursor-shape-v1.xml | build
	wayland-scanner private-code $< $@
build/tablet-protocol.c: /usr/share/wayland-protocols/unstable/tablet/tablet-unstable-v2.xml | build
	wayland-scanner private-code $< $@
build/wayland-client: rdehost/tests/wayland_client.c build/xdg-shell.c build/xdg-shell-client.h $(WAYLAND_HEADERS) $(WAYLAND_SOURCES) build/cursor-shape-client.h build/cursor-shape-protocol.c build/tablet-protocol.c
	$(CC) $(CFLAGS) -Werror $< build/xdg-shell.c $(WAYLAND_SOURCES) build/cursor-shape-protocol.c build/tablet-protocol.c -Ibuild $(shell pkg-config --cflags --libs wayland-client) -o $@
build/gtk-churn build/capture-client build/wayland-client: rdehost/tests/test_accounts.h rdehost/tests/test_accounts.inc
reference-build: build/liblms-compose.so build/librd-pixels.so
build/liblms-compose.so: tests/reference/compose.c tests/reference/compose.h | build
	$(CC) $(CFLAGS) -fPIC -shared $< -o $@
build/librd-pixels.so: tests/reference/pixels.c | build
	$(CC) $(CFLAGS) -std=c11 -fPIC -shared $< -o $@
clean:
	rm -rf build
