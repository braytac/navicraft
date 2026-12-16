#!/usr/bin/env bash
# Records the animated pictures of the README and the website.
#
#   record/record.sh [story ...]      (default: all stories, in Spanish and English;
#                                      LANGS=en for one language)
#
# Needs a MariaDB with the sample data of record/seed.sql at 127.0.0.1:33999
# (user root, password "test"), for example:
#
#   docker run -d --rm --name navicraft-rec -e MARIADB_ROOT_PASSWORD=test \
#       -p 127.0.0.1:33999:3306 mariadb:11
#   docker exec -i navicraft-rec mariadb -uroot -ptest < record/seed.sql
#
# The app runs with a throwaway settings folder inside a headless Weston
# (1360x720, nothing shows on screen; needs the `weston` package).
# Output: shots/anim/<story>-<lang>.gif.
set -euo pipefail
cd "$(dirname "$0")/.."
STORIES=("$@")
[ ${#STORIES[@]} -eq 0 ] && STORIES=(dual readonly autocomplete dba transfer)
WIDTH=${WIDTH:-1000}
cargo build --release --quiet
TMP=$(mktemp -d)
SOCK="navicraft-rec-$$"
WAYLAND_DISPLAY= weston --backend=headless --renderer=gl --width=1360 --height=720 \
    --shell=kiosk-shell.so --socket="$SOCK" --idle-time=0 >"$TMP/weston.log" 2>&1 &
WESTON=$!
trap 'kill $WESTON 2>/dev/null; rm -rf "$TMP"' EXIT
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/$SOCK" ] && break; sleep 0.1; done
mkdir -p shots/anim
for lang in ${LANGS:-es en}; do
    for story in "${STORIES[@]}"; do
        cfg="$TMP/cfg-$lang-$story"
        mkdir -p "$cfg/navicraft"
        cp record/connections.json "$cfg/navicraft/connections.json"
        echo '{"language":"'"$lang"'","show_hidden":false}' > "$cfg/navicraft/settings.json"
        frames="$TMP/frames-$lang-$story"
        # A clean database for every story.
        docker exec -i "${CONTAINER:-navicraft-rec}" mariadb -uroot -ptest -e \
            "DROP DATABASE IF EXISTS sandbox; CREATE DATABASE sandbox CHARACTER SET utf8mb4;" 2>/dev/null || true
        echo "== $story ($lang)"
        env -u DISPLAY WAYLAND_DISPLAY="$SOCK" XDG_CONFIG_HOME="$cfg" ./target/release/navicraft --lang "$lang" --record "$story" --record-dir "$frames"
        out="shots/anim/$story-$lang.gif"
        ffmpeg -loglevel error -y -framerate 12.5 -i "$frames/f_%05d.png" \
            -vf "scale=${WIDTH}:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=192:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
            "$out"
        echo "   $out $(du -h "$out" | cut -f1)"
    done
done
