#!/usr/bin/env bash
set -euo pipefail

scripts=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
media=${WUNDER_MEDIA:-"$scripts/.."}
if [[ ! -r "$media/wunder.glb" || ! -d "$media/art" ]]; then
    printf '请将 WUNDER_MEDIA 指向含 wunder.glb 和 art/ 的宣传片资源目录。\n' >&2
    exit 2
fi
media=$(cd -- "$media" && pwd -P)
if [[ -n ${WUNDER_COPY:-} ]]; then
    captions=$WUNDER_COPY
elif [[ -d "$scripts/../配文" ]]; then
    captions="$scripts/../配文"
else
    captions="$media/../配文"
fi
export WUNDER_COPY
WUNDER_COPY=$(cd -- "$captions" && pwd -P)
export EGL_PLATFORM=${EGL_PLATFORM:-surfaceless}
export OPENBLAS_NUM_THREADS=${OPENBLAS_NUM_THREADS:-1}

preview=0
if [[ ${1:-} == --frame ]]; then
    if [[ $# != 3 || ! $2 =~ ^(短版本|长版本)$ || ! $3 =~ ^[0-9]+([.][0-9]+)?$ ]]; then
        printf '用法：render.sh --frame <短版本|长版本> <秒>\n' >&2
        exit 2
    fi
    preview=1
else
    if [[ $# == 0 ]]; then set -- 短版本 长版本; fi
    for version in "$@"; do
        if [[ ! $version =~ ^(短版本|长版本)$ ]]; then
            printf '用法：render.sh [短版本] [长版本]\n' >&2
            exit 2
        fi
    done
fi

output=${WUNDER_BUILD:-"$PWD/temp/宣传片渲染"}
mkdir -p -- "$output"
output=$(cd -- "$output" && pwd -P)
exec 9>"$output/.render.lock"
if ! flock -n 9; then
    printf '该输出目录正在渲染：%s\n' "$output" >&2
    exit 1
fi
job=$(mktemp -d -- "$output/.render.XXXXXXXX")
trap 'rm -rf -- "$job"' EXIT
cp -- "$scripts/"{*.py,*.frag,*.vert} "$job/"
cd -- "$job"
ln -s -- "$media/art" "$media/wunder.glb" .
g++ -O3 -fPIC -shared "$scripts/render.cpp" -o render.so -lGL -lEGL
python mesh.py
if [[ -r "$media/ao" ]]; then
    ln -s -- "$media/ao" .
else
    g++ -O3 -fopenmp "$scripts/bake.cpp" -o bake
    ./bake
fi

if ((preview)); then
    python export_reel.py "$2" "$3"
    name="预览-$2-$3.png"
    mv -fT -- frame.png "$output/$name"
    printf '%s\n' "$output/$name"
else
    mkdir -p -- "$output/封面"
    for version in "$@"; do
        python export_reel.py "$version"
        # Reverse only the last second so the first decoded image is the exact final frame.
        ffmpeg -nostdin -v error -y -sseof -1 -i "$version.mp4" -map 0:V:0 \
            -vf 'reverse,scale=in_color_matrix=bt709:out_color_matrix=bt601:out_range=full' \
            -frames:v 1 -q:v 1 -pix_fmt yuvj420p -update 1 cover.jpg
        flags=()
        if [[ "$version" == 短版本 ]]; then
            flags=(-brand mp42 -video_track_timescale 30000)
        fi
        ffmpeg -nostdin -v error -y -i "$version.mp4" -i cover.jpg \
            -map 0:V:0 -map 0:a:0 -map 1:v:0 -map_metadata 0 -c copy \
            -disposition:v:1 attached_pic -movflags +faststart "${flags[@]}" covered.mp4
        mv -fT -- cover.jpg "$output/封面/$version.jpg"
        mv -fT -- covered.mp4 "$output/$version.mp4"
        printf '%s\n' "$output/$version.mp4" "$output/封面/$version.jpg"
    done
fi
