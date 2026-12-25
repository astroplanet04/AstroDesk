#!/usr/bin/env bash
# Costruisce e firma l'APK con i soli strumenti dell'SDK, senza Gradle.
# Uso, dalla radice del progetto: bash crates/android/build-apk.sh <file.apk>
# Servono ANDROID_HOME, ANDROID_NDK_HOME, un JDK, zip, python3 e cargo-ndk.
# KEYSTORE e KEYSTORE_PASS (alias "astrodesk") sono facoltativi: senza, la chiave di debug
# nasce sul momento e un APK di un'altra build non si installa sopra questo.
set -euo pipefail

apk="$(realpath -m "${1:?serve il nome dell APK}")"
qui=crates/android/apk
strumenti="$ANDROID_HOME/build-tools/35.0.1"
piattaforma="$ANDROID_HOME/platforms/android-35/android.jar"
minimo=26

versione="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
IFS=. read -r a b c <<<"${versione%%-*}"
codice=$((a * 10000 + b * 100 + c))

cargo ndk -t arm64-v8a -P "$minimo" build --release --locked -p astrodesk-android

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp"/{res/drawable,classi,dex,assets,pacchetto/lib/arm64-v8a} "$(dirname "$apk")"

# Risorse e manifest
cp -r "$qui/res/." "$tmp/res/"
cp crates/app/assets/icon.png "$tmp/res/drawable/icon.png"
python3 scripts/third-party.py >"$tmp/assets/THIRD_PARTY_LICENSES.txt"
"$strumenti/aapt2" compile --dir "$tmp/res" -o "$tmp/res.zip"
"$strumenti/aapt2" link -o "$tmp/base.apk" -I "$piattaforma" --manifest "$qui/AndroidManifest.xml" \
    -A "$tmp/assets" --min-sdk-version "$minimo" --target-sdk-version 34 \
    --version-code "$codice" --version-name "$versione" "$tmp/res.zip"

# Java -> dex
javac -encoding UTF-8 -source 11 -target 11 -Xlint:-options -cp "$piattaforma" -d "$tmp/classi" \
    $(find "$qui/java" -name '*.java')
"$strumenti/d8" --release --min-api "$minimo" --lib "$piattaforma" --output "$tmp/dex" \
    $(find "$tmp/classi" -name '*.class')

# La libreria resta non compressa: Android la carica direttamente dall'APK
cp target/aarch64-linux-android/release/libastrodesk_android.so "$tmp/pacchetto/lib/arm64-v8a/"
cp "$tmp/dex/classes.dex" "$tmp/pacchetto/"
(cd "$tmp/pacchetto" && zip -q -0 -r "$tmp/base.apk" lib classes.dex)
"$strumenti/zipalign" -f -P 16 4 "$tmp/base.apk" "$apk"

if [ -z "${KEYSTORE:-}" ]; then
    KEYSTORE="$tmp/debug.keystore"
    KEYSTORE_PASS=android
    keytool -genkeypair -keystore "$KEYSTORE" -storepass "$KEYSTORE_PASS" -alias astrodesk \
        -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=AstroDesk Debug" 2>/dev/null
fi
export KEYSTORE_PASS
"$strumenti/apksigner" sign --ks "$KEYSTORE" --ks-key-alias astrodesk --ks-pass env:KEYSTORE_PASS "$apk"

# Controlli: firma, allineamento e contenuto
"$strumenti/apksigner" verify --verbose "$apk"
"$strumenti/zipalign" -c -P 16 4 "$apk"
"$strumenti/aapt2" dump badging "$apk" | grep -E "^(package|launchable-activity|native-code)"
rm -f "$apk.idsig"
