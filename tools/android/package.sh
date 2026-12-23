#!/bin/bash
# Build a debug APK from SDL3's Android Activity template and already-built arm64 native libraries.
#   tools/android/package.sh
#   tools/android/package.sh --install
#   tools/android/package.sh --push-data /path/to/the/user's/data-folder
set -euo pipefail
cd "$(dirname "$0")/../.."
ROOT=$PWD
SDK=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}
ABI=${ANDROID_ABI:-arm64-v8a}
case "$ABI" in
    arm64-v8a) ARCH=arm64; MAIN=$ROOT/build/android/game/libmain.so ;;
    x86_64) ARCH=x86_64; MAIN=$ROOT/build/android/x86_64/game/libmain.so ;;
    *) echo "ANDROID_ABI must be arm64-v8a or x86_64" >&2; exit 2 ;;
esac
DEPS=${DEPS:-$ROOT/build/android/$ARCH/deps}
SDL_SRC=$ROOT/build/android/$ARCH/deps-build/sdl
PROJECT=$ROOT/build/android/project-$ARCH
PKG=com.skywardrecomp.android

[ -x "$SDK/platform-tools/adb" ] || { echo "Android SDK platform-tools missing: $SDK" >&2; exit 2; }
[ -d "$SDK/platforms/android-35" ] || { echo "install Android SDK platform 35 under $SDK" >&2; exit 2; }
[ -d "$SDK/build-tools" ] || { echo "install Android SDK build-tools under $SDK" >&2; exit 2; }
[ -f "$MAIN" ] || { echo "missing $MAIN; build with the Android NDK first" >&2; exit 2; }
[ -d "$SDL_SRC/android-project" ] || { echo "missing SDL3 Android template; run tools/android/build_deps.sh" >&2; exit 2; }
[ -f "$DEPS/lib/libSDL3.so" ] || { echo "missing Android SDL3 in $DEPS/lib" >&2; exit 2; }
if [ -n "${JAVA_HOME:-}" ]; then PATH="$JAVA_HOME/bin:$PATH"; export PATH; fi
command -v java >/dev/null || { echo "JDK 17 or newer is required by the SDL Gradle project" >&2; exit 2; }

rm -rf "$PROJECT"
mkdir -p "$PROJECT"
cp -R "$SDL_SRC/android-project/." "$PROJECT/"
mkdir -p "$PROJECT/app/libs/$ABI"
cp "$MAIN" "$PROJECT/app/libs/$ABI/libmain.so"
# Keep each DT_NEEDED soname alias (for example libavcodec.so.61), dereferencing symlinks into real APK files.
for lib in "$DEPS"/lib/lib*.so*; do
    [ -e "$lib" ] || continue
    cp -L "$lib" "$PROJECT/app/libs/$ABI/$(basename "$lib")"
done

# SDLActivity is SDL's supported Android entry point. It loads libSDL3.so then libmain.so.
cat > "$PROJECT/app/build.gradle" <<GRADLE
plugins { id 'com.android.application' }

android {
    namespace 'org.libsdl.app'
    compileSdk 35
    defaultConfig {
        applicationId 'com.skywardrecomp.android'
        minSdk 33
        targetSdk 35
        versionCode 1
        versionName '0.9.0-experimental'
        ndk { abiFilters '$ABI' }
    }
    sourceSets { main { jniLibs.srcDirs = ['libs'] } }
    packaging { jniLibs { useLegacyPackaging = true } }
    buildTypes { debug { minifyEnabled false } }
}
GRADLE
cat > "$PROJECT/app/src/main/AndroidManifest.xml" <<'XML'
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <uses-sdk android:minSdkVersion="33" android:targetSdkVersion="35" />
    <uses-feature android:name="android.hardware.vulkan.version" android:version="0x00403000" android:required="true" />
    <uses-feature android:name="android.hardware.touchscreen" android:required="false" />
    <uses-feature android:name="android.hardware.gamepad" android:required="false" />
    <uses-permission android:name="android.permission.VIBRATE" />
    <application android:label="SkywardRecomp" android:allowBackup="false" android:hasCode="true"
        android:theme="@style/AppTheme" android:hardwareAccelerated="true">
        <activity android:name="org.libsdl.app.SDLActivity" android:exported="true"
            android:screenOrientation="landscape" android:launchMode="singleInstance"
            android:configChanges="layoutDirection|locale|fontScale|orientation|uiMode|screenLayout|screenSize|smallestScreenSize|keyboard|keyboardHidden|navigation">
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>
</manifest>
XML
if [ ! -x "$PROJECT/gradlew" ]; then echo "SDL template has no Gradle wrapper; install Gradle 8.9+" >&2; exit 2; fi
(cd "$PROJECT" && ./gradlew --no-daemon assembleDebug)
APK=$PROJECT/app/build/outputs/apk/debug/app-debug.apk
OUT=$ROOT/build/android/SkywardRecomp-$ARCH-debug.apk
cp "$APK" "$OUT"
echo "APK: $OUT"
for ((i=1; i<=$#; i++)); do
    arg=${!i}
    case "$arg" in
        --install) "$SDK/platform-tools/adb" install -r "$OUT" ;;
        --push-data)
            (( i < $# )) || { echo "--push-data needs a data-folder path" >&2; exit 2; }
            ((i++)); data=${!i}
            [ -d "$data/extracted" ] || { echo "data folder must contain extracted/: $data" >&2; exit 2; }
            stage=$(mktemp -d)
            trap 'rm -rf "$stage"' EXIT
            for item in extracted mods reshade textures save rando fonts backups skywardrecomp.ini; do
                [ ! -e "$data/$item" ] || cp -R "$data/$item" "$stage/"
            done
            GAME=$ROOT/build/android/$ARCH/game/skywardgame.so
            if [ -f "$GAME" ]; then
                cp "$GAME" "$stage/extracted/"
                [ ! -f "$GAME.id" ] || cp "$GAME.id" "$stage/extracted/"
            fi
            "$SDK/platform-tools/adb" shell "rm -rf /data/local/tmp/skywardrecomp && mkdir -p /data/local/tmp/skywardrecomp"
            "$SDK/platform-tools/adb" push "$stage/." /data/local/tmp/skywardrecomp/
            "$SDK/platform-tools/adb" shell "run-as $PKG sh -c 'cp -R /data/local/tmp/skywardrecomp/. files/' && rm -rf /data/local/tmp/skywardrecomp"
            ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done
