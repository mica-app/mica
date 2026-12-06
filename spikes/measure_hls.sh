#!/bin/zsh
# Runs hls_check and reports peak memory of the app and of the decoder processes it spawned.
# Counts only VTDecoderXPCService pids that appear during the run, one footprint call per pid,
# sampled every 0.25 s. Logs go to a fresh mktemp -d directory (never a fixed /tmp path).
# Usage: measure_hls.sh <label> <src> <seconds> <maxHeight> <buffer> [audio]
label=$1; shift
fp1(){ footprint -f bytes $1 2>/dev/null | awk '/Footprint:/ {for(i=1;i<=NF;i++) if($i=="Footprint:") {print int($(i+1)/1048576); exit}}'; }
logdir=$(mktemp -d "${${TMPDIR:-/tmp}%/}/measure_hls.XXXXXX") || exit 1
log="$logdir/$label.log"
before=" $(pgrep -f VTDecoderXPCService | tr '\n' ' ') "
[[ -n ${before// /} ]] && echo "note: excluding pre-existing decoder pids:${before% }"
"${0:A:h}/hls_check" "$@" > "$log" 2>&1 & p=$!
pa=0; pd=0
while kill -0 $p 2>/dev/null; do sleep 0.25
  a=$(fp1 $p); d=0
  for q in $(pgrep -f VTDecoderXPCService); do [[ $before == *" $q "* ]] || d=$((d + ${$(fp1 $q):-0})); done
  (( ${a:-0} > pa )) && pa=$a; (( d > pd )) && pd=$d
done
printf "%-22s app %4d MB  decoder %4d MB  total %4d MB  | %s\n" "$label" $pa $pd $((pa+pd)) "$(tail -1 "$log")"
echo "log: $log"
