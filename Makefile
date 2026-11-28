SHELL := /bin/zsh
ROOT := $(CURDIR)
# Build root. Defaults to a repo-local cache; SSD=/Volumes/slukedev (environment or command line) also moves CARGO_HOME and RUSTUP_HOME there.
SSD ?= $(CURDIR)/.cache
ifneq ($(origin SSD),file)
export SSD
endif
ENV := source $(ROOT)/scripts/env.sh
SPM := --package-path CastKit --scratch-path $(SSD)/Cast-build/swiftpm --cache-path $(SSD)/Cast-build/spm-cache

.PHONY: all core rust-check test test-rust test-swift project app release verify install dist clean

all: core project app

core:
	$(ROOT)/scripts/build-core.sh

rust-check:
	$(ENV); cd core && cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

test-rust:
	$(ENV); cd core && cargo test --workspace --locked

test-swift:
	$(ENV); swift test $(SPM)

test: test-rust test-swift

project:
	cd App && xcodegen generate

app: project
	$(ENV); xcodebuild -project App/Cast.xcodeproj -scheme Cast -destination 'platform=macOS' \
	  -derivedDataPath $$DERIVED_DATA build

RELEASE_DD := $(SSD)/DerivedData/Cast-release
RELEASE_APP := $(RELEASE_DD)/Build/Products/Release/Cast.app
VERSION = $(shell /usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' $(RELEASE_APP)/Contents/Info.plist)

release: project
	$(ENV); xcodebuild -project App/Cast.xcodeproj -scheme Cast -configuration Release -destination 'platform=macOS' \
	  -derivedDataPath $(RELEASE_DD) build

verify:
	codesign --verify --deep --strict --verbose=2 $(RELEASE_APP)
	codesign -dvv $(RELEASE_APP) 2>&1 | grep -q 'Authority=Developer ID Application' || { echo 'Cast.app is not signed with Developer ID'; exit 1; }
	@for appex in $(RELEASE_APP)/Contents/PlugIns/*.appex; do codesign --verify --strict "$$appex" || exit 1; done
	@codesign -d --entitlements - $(RELEASE_APP) 2>&1 | grep -q 'get-task-allow' && { echo 'Release build carries get-task-allow'; exit 1; }; true

# Builds Release, verifies the signature, and replaces /Applications/Cast.app. Quit Cast first.
install: release verify
	rm -rf /Applications/Cast.app.new
	ditto $(RELEASE_APP) /Applications/Cast.app.new
	rm -rf /Applications/Cast.app
	mv /Applications/Cast.app.new /Applications/Cast.app
	/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f /Applications/Cast.app
	pluginkit -a /Applications/Cast.app/Contents/PlugIns/CastControl.appex
	pluginkit -a /Applications/Cast.app/Contents/PlugIns/CastShare.appex

# Zip of the signed, not notarized Release build in build/.
dist: release verify
	mkdir -p build
	ditto -c -k --keepParent $(RELEASE_APP) build/Cast-$(VERSION).zip

clean:
	$(ENV); rm -rf $$CARGO_TARGET_DIR $$DERIVED_DATA build $(SSD)/Cast-build/swiftpm
