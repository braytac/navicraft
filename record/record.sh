#!/usr/bin/env bash
# Records the animated pictures and the pictures of the website.
#
#   record/record.sh [story ...]      (default: all stories, in Spanish and English;
#                                      LANGS=es for one language)
#
# Stories: dual (compare two servers in the double panel), sqlserver (automatic
# detection, design, maintenance), ssh (built-in SSH client), dump (SQL dump and
# restore), shots (clean still pictures). Output:
#   $OUT/anim/<story>-<lang>.gif      animated pictures (OUT defaults to shots)
#   $OUT/<name>.png                   still pictures (Spanish run only)
#
# Needs these containers with invented data (all ports on 127.0.0.1):
#
#   docker network create navicraft-demo
#   # "localhost" (54401) and "Producción" (54402): two PostgreSQL, database `portal`
#   for n in dev:54401 prod:54402; do
#     docker run -d --name navicraft-demo-${n%%:*} --network navicraft-demo -p 127.0.0.1:${n##*:}:5432 \
#       -e POSTGRES_USER=dba -e POSTGRES_PASSWORD=demo1234 -e POSTGRES_DB=portal \
#       -v "$PWD/record:/seed:ro" postgres:17-alpine
#   done
#   docker exec -i navicraft-demo-dev  psql -q -U dba -d portal -f /seed/seed-portal-dev.sql
#   docker exec -i navicraft-demo-prod psql -q -U dba -d portal -f /seed/seed-portal-prod.sql
#   # SSH bastion (2222) in front of "Producción"
#   docker run -d --name navicraft-demo-bastion --network navicraft-demo -p 127.0.0.1:2222:22 alpine:3.20 sh -c \
#     'apk add --no-cache openssh && adduser -D dba && echo dba:demo1234 | chpasswd && ssh-keygen -A && exec /usr/sbin/sshd -D -e'
#   # SQL Server (14330), database `almacen`
#   docker run -d --name navicraft-mssql-test -p 127.0.0.1:14330:1433 -e ACCEPT_EULA=Y \
#       -e 'MSSQL_SA_PASSWORD=Navi_Test_2026!' mcr.microsoft.com/mssql/server:2022-latest
#   docker cp record/seed-almacen.sql navicraft-mssql-test:/tmp/ && docker exec navicraft-mssql-test \
#       /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P 'Navi_Test_2026!' -b -i /tmp/seed-almacen.sql
#
# The app runs with a throwaway settings folder and a fake HOME (so the real
# ~/.ssh is never touched) inside a headless Weston (1360x720, nothing shows on
# screen; needs the `weston` package).
set -euo pipefail
cd "$(dirname "$0")/.."
STORIES=("$@")
[ ${#STORIES[@]} -eq 0 ] && STORIES=(dual sqlserver ssh dump shots)
WIDTH=${WIDTH:-1000}
FAKE_HOME=/tmp/dba-home
cargo build --release --quiet
TMP=$(mktemp -d)
SOCK="navicraft-rec-$$"
WAYLAND_DISPLAY= weston --backend=headless --renderer=gl --width=1360 --height=720 \
    --shell=kiosk-shell.so --socket="$SOCK" --idle-time=0 >"$TMP/weston.log" 2>&1 &
WESTON=$!
trap 'kill $WESTON 2>/dev/null; rm -rf "$TMP" "$FAKE_HOME"' EXIT
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/$SOCK" ] && break; sleep 0.1; done
OUT=${OUT:-shots}
mkdir -p "$OUT/anim"
for lang in ${LANGS:-es en}; do
    for story in "${STORIES[@]}"; do
        cfg="$TMP/cfg-$lang-$story"
        rm -rf "$cfg" "$FAKE_HOME"
        mkdir -p "$cfg/navicraft" "$FAKE_HOME"
        cp record/connections.json "$cfg/navicraft/connections.json"
        echo '{"language":"'"$lang"'","show_hidden":false}' > "$cfg/navicraft/settings.json"
        frames="$TMP/frames-$lang-$story"
        # Clean state: the copy made by the "dump" story.
        docker exec navicraft-demo-dev psql -U dba -d postgres -qc "DROP DATABASE IF EXISTS portal_copia" >/dev/null 2>&1 || true
        echo "== $story ($lang)"
        env -u DISPLAY HOME="$FAKE_HOME" WAYLAND_DISPLAY="$SOCK" XDG_CONFIG_HOME="$cfg" \
            ./target/release/navicraft --lang "$lang" --record "$story" --record-dir "$frames"
        if [ "$lang" = es ]; then
            # Still pictures taken by the story (name.png beside the frames).
            for png in "$frames"/*.png; do
                case "$(basename "$png")" in f_*) ;; *) cp "$png" "$OUT/$(basename "$png")" ;; esac
            done
        fi
        if [ "$story" != shots ] && ls "$frames"/f_*.png >/dev/null 2>&1; then
            out="$OUT/anim/$story-$lang.gif"
            ffmpeg -loglevel error -y -framerate 12.5 -i "$frames/f_%05d.png" \
                -vf "scale=${WIDTH}:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=192:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
                "$out"
            echo "   $out $(du -h "$out" | cut -f1)"
        fi
    done
done
