BINARY    := tmms
CARGO     := cargo
SCRIPT_DIR := $(dir $(abspath $(lastword $(MAKEFILE_LIST))))
RELEASE   := $(SCRIPT_DIR)target/release/$(BINARY)
CONFIG_DIR := $(HOME)/.config/$(BINARY)
CONFIG_SRC := $(SCRIPT_DIR)files/config.toml

# Detect Termux vs standard Linux
ifeq ($(or $(TERMUX_VERSION),$(wildcard /data/data/com.termux)),)
  INSTALL_DIR := /usr/local/bin
  SUDO        := sudo
else
  INSTALL_DIR := $(HOME)/bin
  SUDO        :=
endif

.PHONY: all build install uninstall clean mrproper

all: build

build:
	$(CARGO) build --release

install: build
	@mkdir -p "$(INSTALL_DIR)"
	$(SUDO) install -m 755 "$(RELEASE)" "$(INSTALL_DIR)/$(BINARY)"
	@if [ ! -f "$(CONFIG_DIR)/config.toml" ]; then \
		mkdir -p "$(CONFIG_DIR)"; \
		cp "$(CONFIG_SRC)" "$(CONFIG_DIR)/config.toml"; \
		echo "✓ Default config installed to $(CONFIG_DIR)/config.toml"; \
	else \
		echo "  Config already exists at $(CONFIG_DIR)/config.toml — not overwriting."; \
	fi
	@echo "✓ $(BINARY) installed to $(INSTALL_DIR)/$(BINARY)"

uninstall:
	$(SUDO) rm -f "$(INSTALL_DIR)/$(BINARY)"
	@echo "✓ $(BINARY) removed from $(INSTALL_DIR)"
	@echo "  Config kept at $(CONFIG_DIR) (remove manually if desired)"

# Remove the build files but the release binary, kept for a later install
clean:
	@if [ -f "$(RELEASE)" ]; then \
		kept=$$(mktemp) && cp -p "$(RELEASE)" "$$kept" && \
		$(CARGO) clean && \
		mkdir -p "$(dir $(RELEASE))" && mv "$$kept" "$(RELEASE)" && \
		echo "✓ Cleaned; release binary kept at $(RELEASE)"; \
	else \
		$(CARGO) clean; \
	fi

# Remove every generated file, the release binary included
mrproper:
	$(CARGO) clean
	rm -rf "$(SCRIPT_DIR)target"
