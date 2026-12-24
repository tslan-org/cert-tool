#!/usr/bin/env bash
# Makes the H.264 clips BV-21.1 and BV-56.1 send to a listener: a second
# of a moving test pattern, in Constrained Baseline, one IDR picture and
# then P pictures, with no sound. They are kept in the repository, so this
# is only for changing them. It needs ffmpeg with libx264.
#
#   scripts/make-video-clips.sh
set -euo pipefail

clips=$(cd "$(dirname "$0")/.." && pwd)/crates/tslan-cert-suites/clips
mkdir -p "$clips"

# clip NAME SIZE FRAMES_PER_SECOND LEVEL KILOBITS
clip() {
    ffmpeg -hide_banner -loglevel error -y \
        -f lavfi -i "testsrc2=size=$2:rate=$3:duration=1" -an \
        -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" \
        -c:v libx264 -preset slow -profile:v baseline -level:v "$4" \
        -b:v "$5k" -maxrate "$5k" -bufsize "$(($5 / 2))k" \
        -x264-params "keyint=$3:min-keyint=$3:scenecut=0:ref=1:sar=1/1:colorprim=bt709:transfer=bt709:colormatrix=bt709:range=tv:threads=1" \
        -bsf:v "filter_units=remove_types=6" \
        -f h264 "$clips/$1.h264"
}

clip 720p30 1280x720 30 3.1 1000
clip 1080p30 1920x1080 30 4.0 1500
clip 1080p60 1920x1080 60 4.2 2000
clip 2160p30 3840x2160 30 5.1 3500
ls -l "$clips"
