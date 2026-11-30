#!/bin/zsh
# bin/game_harness.sh <sample.tlsp> [frames=150] [timeout-seconds=150] [state-atom=state]
# Runs a copy of an atom-based raylib sample with a hidden, unfocused window. The copy
# stops itself after <frames>, saves _shot_<name>.png five frames before the end and
# prints FINAL <deref of the state atom> and FRAMES <count>.
cd "$(dirname "$0")/.."
src=$1; frames=${2:-150}; name=$(basename $src .tlsp)
tmp=samples/_harness_$name.tlsp
python3 - "$src" "$tmp" "$frames" "$name" ${4:-state} <<'PY'
import sys,re
src,tmp,frames,name=sys.argv[1:5]
t=open(src).read()
t=t.replace(":refer [", ":refer [TakeScreenshot SetConfigFlags ",1)
# FLAG_WINDOW_HIDDEN | FLAG_WINDOW_UNFOCUSED: no window on screen, no keyboard focus
t=t.replace("(InitWindow ", "(SetConfigFlags 2176)\n(InitWindow ",1)
hook='''(def harness-frames (atom 0))
(defn harness-done? []
  (do (swap! harness-frames inc)
      (if (= @harness-frames %d) (TakeScreenshot "_shot_%s.png") nil)
      (or (WindowShouldClose) (> @harness-frames %d))))

''' % (int(frames)-5, name, int(frames))
ATOM=sys.argv[5] if len(sys.argv)>5 else 'state'
i=t.index("(defn ")
t=t[:i]+hook+t[i:].replace("(WindowShouldClose)","(harness-done?)")
t=t.replace("(CloseWindow)",'(println (str "FINAL " @%s))\n(println (str "FRAMES " @harness-frames))\n(CloseWindow)' % ATOM)
open(tmp,'w').write(t)
PY
export DYLD_FALLBACK_LIBRARY_PATH=/usr/local/lib
out=$(mktemp)
./target/debug/tantalisp --file $tmp > $out 2>&1 &
pid=$!
( sleep ${3:-150}; kill $pid 2>/dev/null ) &
wait $pid 2>/dev/null
echo "exit=$?"
rm -f $tmp
grep -v '^INFO\|^    >\|^WARNING: GLFW' $out | tail -12
ls -la _shot_$name.png 2>/dev/null
