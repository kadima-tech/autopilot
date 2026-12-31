# Standard input is a pipe from the test: "server <pid>" names the server to stop, "closed" says the test cleaned up, and an end without it that the test is gone.
trap '' HUP INT TERM

born() {
  ps -o lstart= -p "$1"
}

# Another process can have the number of a server that ended.
runs() {
  [ -n "$started" ] && [ "$(born "$server")" = "$started" ]
}

server=
started=
real=$(cd "$FOLDER" && pwd -P) || real=$FOLDER
while read -r word value; do
  case $word in
    server) server=$value started=$(born "$value") ;;
    closed) exit 0 ;;
  esac
done

if runs; then
  kill -TERM "$server"
  round=0
  while runs && [ "$round" -lt 50 ]; do
    round=$((round + 1))
    sleep 0.1
  done
  runs && kill -KILL "$server"
fi

[ -n "$FOLDER" ] || exit 0
socket=$(cat "$FOLDER/pg/postmaster.pid" "$FOLDER/data/pgdata-native/postmaster.pid" 2>/dev/null | sed -n 5p)
own="-D ($(printf '%s\n%s\n' "$FOLDER" "$real" | sed 's/[][\.*^$+?(){}|]/\\&/g' | paste -sd '|' -))/"
signal=QUIT
quiet=0
round=0
while [ "$quiet" -lt 10 ] && [ "$round" -lt 200 ]; do
  round=$((round + 1))
  [ "$round" -eq 100 ] && signal=KILL
  if pkill -"$signal" -f -- "$own"; then
    quiet=0
  else
    quiet=$((quiet + 1))
    rm -rf "$FOLDER"
  fi
  sleep 0.1
done
case $socket in */pgl-*) rm -rf "$socket" "$socket.log" ;; esac
