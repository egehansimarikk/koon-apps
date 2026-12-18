# Kōon apps — build, install and release packaging.
#
#   make build                 release binaries
#   make test / make lint      cargo test / fmt + clippy
#   make dist                  dist/koon-apps-linux-x86_64.tar.gz (+ .sha256)
#   make dist-check            verify the tarball against the koon-dist manifest
#   make install [PREFIX=/usr/local] [DESTDIR=]
#   make uninstall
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

ICON_DIR        := share/icons/hicolor/scalable/apps
ICON_FILES      := $(sort $(wildcard assets/icons/hicolor/scalable/apps/*.svg))
DESKTOP_FILES   := $(sort $(wildcard assets/desktop/*.desktop))
AUTOSTART_FILES := $(sort $(wildcard assets/autostart/*.desktop))

.PHONY: all build test lint fmt dist dist-check install uninstall clean

all: build

build:
	$(CARGO) build --release --locked $(addprefix -p ,$(BINS))

test:
	$(CARGO) test --workspace --locked

lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings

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

clean:
	rm -rf $(DIST_DIR)
	$(CARGO) clean
