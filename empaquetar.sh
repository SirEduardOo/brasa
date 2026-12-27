#!/bin/zsh
# Compila Brasa y crea dist/Brasa.app. Con --instalar la copia a ~/Applications.
set -euo pipefail
cd "${0:A:h}"
[[ -f "$HOME/.cargo/env" ]] && . "$HOME/.cargo/env"

cargo build --release
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/Brasa.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/brasa "$app/Contents/MacOS/brasa"

iconos=$(mktemp -d)/brasa.iconset
mkdir -p "$iconos"
for t in 16 32 128 256 512; do
  sips -s format png -z $t $t assets/icon.svg --out "$iconos/icon_${t}x${t}.png" >/dev/null
  sips -s format png -z $((t * 2)) $((t * 2)) assets/icon.svg --out "$iconos/icon_${t}x${t}@2x.png" >/dev/null
done
iconutil -c icns "$iconos" -o "$app/Contents/Resources/brasa.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Brasa</string>
  <key>CFBundleDisplayName</key><string>Brasa</string>
  <key>CFBundleIdentifier</key><string>local.brasa.terminal</string>
  <key>CFBundleExecutable</key><string>brasa</string>
  <key>CFBundleIconFile</key><string>brasa</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict></plist>
PLIST

codesign --force --sign - "$app"
echo "Lista: $PWD/$app"

if [[ "${1:-}" == "--instalar" ]]; then
  mkdir -p "$HOME/Applications"
  ditto "$app" "$HOME/Applications/Brasa.app"
  echo "Instalada en $HOME/Applications/Brasa.app"
fi
