# Kōon apps — build, install and release packaging.
#
#   make build                 release binaries
#   make test / make lint      cargo test / fmt + clippy
#   make dist                  dist/koon-apps-linux-x86_64.tar.gz (+ .sha256)
#   make dist-check            verify the tarball against the koon-dist manifest
#   make install [PREFIX=/usr/local] [DESTDIR=]
#   make uninstall
#
# koon-browser is released on its own (tags browser-v*) and needs CEF:
#   make browser-build         release binary (CEF headers go to $(CEF_CACHE))
#   make browser-test / browser-lint
#   make browser-dist          dist/koon-browser-linux-x86_64.tar.gz (+ .sha256)
#   make browser-dist-check    verify that tarball (manifest, checksum, ldd, --version)
#   make browser-smoke         load koon://newtab from that tarball, headless

BINS := koon-hub koon-welcome koon-perf koon-audio koon-capture koon-clip koon-wall

CARGO      ?= cargo
PREFIX     ?= /usr/local
DESTDIR    ?=
SYSCONFDIR ?= /etc
DIST_NAME  := koon-apps-linux-x86_64
DIST_DIR   := dist
STAGE      := $(DIST_DIR)/$(DIST_NAME)
TARBALL    := $(DIST_DIR)/$(DIST_NAME).tar.gz
RELEASE    := target/release

BROWSER_DIST_NAME := koon-browser-linux-x86_64
BROWSER_STAGE     := $(DIST_DIR)/$(BROWSER_DIST_NAME)
BROWSER_TARBALL   := $(DIST_DIR)/$(BROWSER_DIST_NAME).tar.gz
BROWSER_ASSETS    := apps/koon-browser/assets
BROWSER_LOCALES := de en-US es es-419 fr ja ru tr
CEF_CACHE         ?= $(or $(XDG_CACHE_HOME),$(HOME)/.cache)/koon-cef
BROWSER_CARGO     := CEF_PATH=$(CEF_CACHE) $(CARGO)

ICON_DIR        := share/icons/hicolor/scalable/apps
ICON_FILES      := $(sort $(wildcard assets/icons/hicolor/scalable/apps/*.svg))
DESKTOP_FILES   := $(sort $(wildcard assets/desktop/*.desktop))
AUTOSTART_FILES := $(sort $(wildcard assets/autostart/*.desktop))

.PHONY: all build test lint fmt dist dist-check install uninstall clean
.PHONY: browser-build browser-test browser-lint browser-dist browser-dist-check browser-smoke

all: build

build:
	$(CARGO) build --release --locked $(addprefix -p ,$(BINS))

test:
	$(CARGO) test --workspace --exclude koon-browser --locked

lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --exclude koon-browser --all-targets --locked -- -D warnings

fmt:
	$(CARGO) fmt --all

dist: build
	rm -rf $(STAGE) $(TARBALL) $(TARBALL).sha256
	install -d $(STAGE)/bin $(STAGE)/share/applications $(STAGE)/$(ICON_DIR) $(STAGE)/etc/xdg/autostart
	install -m755 $(addprefix $(RELEASE)/,$(BINS)) $(STAGE)/bin/
	install -m644 $(DESKTOP_FILES) $(STAGE)/share/applications/
	install -m644 $(ICON_FILES) $(STAGE)/$(ICON_DIR)/
	install -m644 $(AUTOSTART_FILES) $(STAGE)/etc/xdg/autostart/
	install -m755 assets/dist/install.sh $(STAGE)/install.sh
	install -m644 LICENSE $(STAGE)/LICENSE
	tar -C $(DIST_DIR) --owner=0 --group=0 --numeric-owner --sort=name -czf $(TARBALL) $(DIST_NAME)
	cd $(DIST_DIR) && sha256sum $(DIST_NAME).tar.gz > $(DIST_NAME).tar.gz.sha256
	@echo "Created $(TARBALL)"

dist-check:
	@test -f $(TARBALL) || { echo "missing $(TARBALL); run make dist" >&2; exit 1; }
	@tar -tzf $(TARBALL) | grep -v '/$$' | sort > $(DIST_DIR)/.actual
	@$(CARGO) run --quiet --locked -p koon-dist | sort > $(DIST_DIR)/.expected
	@diff -u $(DIST_DIR)/.expected $(DIST_DIR)/.actual && echo "$(TARBALL): contents match the manifest"
	@cd $(DIST_DIR) && sha256sum -c $(DIST_NAME).tar.gz.sha256
	@rm -f $(DIST_DIR)/.actual $(DIST_DIR)/.expected

install:
	install -d $(DESTDIR)$(PREFIX)/bin $(DESTDIR)$(PREFIX)/share/applications $(DESTDIR)$(PREFIX)/$(ICON_DIR) $(DESTDIR)$(SYSCONFDIR)/xdg/autostart
	install -m755 $(addprefix $(RELEASE)/,$(BINS)) $(DESTDIR)$(PREFIX)/bin/
	install -m644 $(DESKTOP_FILES) $(DESTDIR)$(PREFIX)/share/applications/
	install -m644 $(ICON_FILES) $(DESTDIR)$(PREFIX)/$(ICON_DIR)/
	install -m644 $(AUTOSTART_FILES) $(DESTDIR)$(SYSCONFDIR)/xdg/autostart/

uninstall:
	rm -f $(addprefix $(DESTDIR)$(PREFIX)/bin/,$(BINS))
	rm -f $(addprefix $(DESTDIR)$(PREFIX)/share/applications/,$(notdir $(DESKTOP_FILES)))
	rm -f $(addprefix $(DESTDIR)$(PREFIX)/$(ICON_DIR)/,$(notdir $(ICON_FILES)))
	rm -f $(addprefix $(DESTDIR)$(SYSCONFDIR)/xdg/autostart/,$(notdir $(AUTOSTART_FILES)))

# --- koon-browser -------------------------------------------------------------

browser-build:
	$(BROWSER_CARGO) build --release --locked -p koon-browser

browser-test:
	$(BROWSER_CARGO) test --locked -p koon-browser

browser-lint:
	$(CARGO) fmt -p koon-browser -- --check
	$(BROWSER_CARGO) clippy --locked -p koon-browser --all-targets -- -D warnings

# Stages the tarball with scripts/stage-browser.sh; the CEF runtime comes from
# scripts/fetch-cef.sh (pinned in apps/koon-browser/cef.env).
browser-dist: browser-build
	KOON_CEF_CACHE=$(CEF_CACHE) scripts/stage-browser.sh $(RELEASE)/koon-browser $(BROWSER_STAGE) $(BROWSER_LOCALES)
	tar -C $(DIST_DIR) --owner=0 --group=0 --numeric-owner --sort=name -czf $(BROWSER_TARBALL) $(BROWSER_DIST_NAME)
	cd $(DIST_DIR) && sha256sum $(BROWSER_DIST_NAME).tar.gz > $(BROWSER_DIST_NAME).tar.gz.sha256
	@echo "Created $(BROWSER_TARBALL)"

browser-dist-check:
	@test -f $(BROWSER_TARBALL) || { echo "missing $(BROWSER_TARBALL); run make browser-dist" >&2; exit 1; }
	@$(CARGO) run --quiet --locked -p koon-dist -- --browser > $(DIST_DIR)/.browser-expected
	scripts/check-browser-dist.sh $(BROWSER_TARBALL) $(DIST_DIR)/.browser-expected
	@rm -f $(DIST_DIR)/.browser-expected

browser-smoke:
	@test -f $(BROWSER_TARBALL) || { echo "missing $(BROWSER_TARBALL); run make browser-dist" >&2; exit 1; }
	scripts/smoke-browser.sh $(BROWSER_TARBALL)

clean:
	rm -rf $(DIST_DIR)
	$(CARGO) clean
