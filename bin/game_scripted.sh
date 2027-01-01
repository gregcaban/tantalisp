#!/bin/zsh
# bin/game_scripted.sh <sample.tlsp> <frames> [timeout-seconds=240]
# For a sample with MAX_FRAMES / AUTOPLAY / SHOT_FRAME / SHOT_PATH knobs (the platformers):
# runs a copy with a hidden, unfocused window and scripted input for <frames>, saving
# _shot_<name>.png five frames before the end.
cd "$(dirname "$0")/.."
src=$1; n=$2; name=$(basename $src .tlsp); tmp=samples/_scripted_$name.tlsp
python3 - "$src" "$tmp" "$n" "$name" <<'PY'
import sys
src,tmp,n,name=sys.argv[1:]
t=open(src).read()
t=t.replace("(def MAX_FRAMES 0)","(def MAX_FRAMES %s)"%n).replace("(def SHOT_FRAME 0)","(def SHOT_FRAME %d)"%(int(n)-5))
t=t.replace('(def SHOT_PATH "platformer.png")','(def SHOT_PATH "_shot_%s.png")'%name).replace("(def AUTOPLAY false)","(def AUTOPLAY true)")
t=t.replace(":refer [", ":refer [SetConfigFlags ",1).replace("(InitWindow ","(SetConfigFlags 2176)\n(InitWindow ",1)
open(tmp,'w').write(t)
PY
export DYLD_FALLBACK_LIBRARY_PATH=/usr/local/lib
out=$(mktemp)
./target/debug/tantalisp --file $tmp > $out 2>&1 &
pid=$!
( sleep ${3:-240}; kill $pid 2>/dev/null ) &
wait $pid 2>/dev/null
echo "exit=$?"
rm -f $tmp
grep -v '^INFO\|^    >\|^WARNING: GLFW' $out | tail -8
