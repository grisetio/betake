# units.h264

Generated offline on 2026-11-12 with FFmpeg 9.0.2 and libx264 0-unstable-2025-09-10 from nixpkgs (`nix shell nixpkgs#ffmpeg`), from FFmpeg's synthetic `testsrc2` source, so it holds no captured page data:

```
ffmpeg -f lavfi -i testsrc2=size=128x96:rate=30 -frames:v 12 -c:v libx264 \
  -profile:v baseline -level 3.1 -pix_fmt yuv420p \
  -x264-params keyint=6:min-keyint=6:scenecut=0:bframes=0:repeat-headers=1:aud=1 \
  -bsf:v h264_mp4toannexb -f h264 units.h264
```

SHA-256 `19d3a1ce459aa0cdc44f511b98af71d663886ded70f75ad97e30298fe7dfcdec`. It stands in for #400's capture output until that lands: `mediatest.Units` splits it at access unit delimiters, rewrites every start code to four bytes and gives each unit #400's v1 header.
