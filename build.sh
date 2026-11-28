#!/bin/bash
# Builds build/Zooompile.app. Run: ./build.sh && open build/Zooompile.app
set -euo pipefail
cd "$(dirname "$0")"

APP=build/Zooompile.app
pkill -x Zooompile 2>/dev/null || true
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"

swiftc -O -swift-version 5 Sources/*.swift -o "$APP/Contents/MacOS/Zooompile" \
  -framework AppKit -framework SwiftUI -framework Vision -framework Carbon
cp Info.plist "$APP/Contents/"

# Sign with a stable identity so the Screen Recording permission survives rebuilds.
IDENTITY=$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/{print $2; exit}')
codesign --force --sign "${IDENTITY:--}" "$APP"
echo "Built $APP"
