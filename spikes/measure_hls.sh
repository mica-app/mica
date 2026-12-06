#!/bin/zsh
# Runs hls_check and reports peak memory of the app and of the decoder processes it spawned.
# Counts only VTDecoderXPCService pids that appear during the run, one footprint call per pid.
# Usage: measure_hls.sh <label> <src> <seconds> <maxHeight> <buffer> [audio]
label=$1; shift
fp1(){ footprint -f bytes $1 2>/dev/null | awk '/Footprint:/ {for(i=1;i<=NF;i++) if($i=="Footprint:") {print int($(i+1)/1048576); exit}}'; }
before=" $(pgrep -f VTDecoderXPCService | tr '\n' ' ') "
"${0:A:h}/hls_check" "$@" > "/tmp/hls_$label.log" 2>&1 & p=$!
pa=0; pd=0
while kill -0 $p 2>/dev/null; do sleep 1
  a=$(fp1 $p); d=0
  for q in $(pgrep -f VTDecoderXPCService); do [[ $before == *" $q "* ]] || d=$((d + $(fp1 $q))); done
  (( a > pa )) && pa=$a; (( d > pd )) && pd=$d
done
printf "%-22s app %4d MB  decoder %4d MB  total %4d MB  | %s\n" "$label" $pa $pd $((pa+pd)) "$(tail -1 /tmp/hls_$label.log)"
