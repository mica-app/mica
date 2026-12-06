#!/bin/zsh
# For each clip x mode: play 20s, report peak RAM of the app plus the decoder process(es) macOS spawns for it.
# Only decoder processes that did not exist before the run are counted, one footprint call per pid.
cd "${0:A:h}"
fp1(){ footprint -f bytes $1 2>/dev/null | awk '/Footprint:/ {for(i=1;i<=NF;i++) if($i=="Footprint:") {print int($(i+1)/1048576); exit}}'; }
printf "%-9s %-9s %6s %8s %7s  %s\n" clip mode app decoder total playback
for clip in 1080p60 720p60 720p30 480p30; do
  for mode in avplayer layer vt-bgra vt-nv12; do
    sleep 3; before=" $(pgrep -f VTDecoderXPCService | tr '\n' ' ') "
    ./lowplay clips/$clip.mp4 $mode 20 > run.log 2>&1 & p=$!; pa=0; pd=0
    while kill -0 $p 2>/dev/null; do sleep 1
      a=$(fp1 $p); d=0
      for q in $(pgrep -f VTDecoderXPCService); do [[ $before == *" $q "* ]] || d=$((d + $(fp1 $q))); done
      (( a > pa )) && pa=$a; (( d > pd )) && pd=$d; done
    printf "%-9s %-9s %4d MB %5d MB %4d MB  %s\n" $clip $mode $pa $pd $((pa+pd)) "$(grep '^t=' run.log | tail -1)"
  done
done
