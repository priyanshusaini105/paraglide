#!/bin/bash
# Live check on a Mac (CI runs it): screen, pointer, keys, then the real window with typed requests that
# need no model. Leaves pictures and logs in target/live. It opens apps, clicks and types.
set -uo pipefail
cd "$(dirname "$0")/../.."
out=target/live; mkdir -p "$out/bin" models
app=target/release/paraglide
"$app" doctor | tee "$out/doctor.txt"
"$app" native 2>&1 | tee "$out/native.txt" || { screencapture -x "$out/native.png"; exit 1; }
[ -f models/ggml-base.bin ] || curl -sSL -o models/ggml-base.bin https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin
# A silent microphone in real time, so it runs without one.
printf '#!/bin/bash\nwhile head -c 3200 /dev/zero; do sleep 0.1; done\n' > "$out/bin/ffmpeg"; chmod +x "$out/bin/ffmpeg"
mkfifo "$out/in"
PATH="$PWD/$out/bin:$PATH" PARAGLIDE_MIC_WAV=silence "$app" ui --live --whisper base < "$out/in" > "$out/ui.txt" 2>&1 &
pid=$!
exec 3> "$out/in"
for _ in $(seq 120); do grep -q '^listening:' "$out/ui.txt" && break; sleep 0.5; done
sleep 2; screencapture -x "$out/window.png"
echo "open textedit" >&3; sleep 5; screencapture -x "$out/working.png"
echo "press ctrl n" >&3; sleep 2
echo "type hello from paraglide" >&3; sleep 2
echo "select all" >&3; sleep 1; echo "copy" >&3; sleep 2
screencapture -x "$out/typed.png"
got=$(pbpaste | tr '[:upper:]' '[:lower:]'); # TextEdit capitalizes the first letter
kill $pid; cat "$out/ui.txt"
[ "$got" = "hello from paraglide" ] || { echo "FAIL: the document holds '$got'"; exit 1; }
echo "PASS: opened TextEdit, typed, selected and copied by request"
