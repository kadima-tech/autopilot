# Standard input is a pipe from the test: "server <pid>" names the server to stop, "closed" says the test cleaned up, and an end without it that the test is gone.
trap '' HUP INT TERM

server=
while read -r word value; do
  case $word in
    server) server=$value ;;
    closed) exit 0 ;;
  esac
done

if [ -n "$server" ]; then
  kill -TERM "$server"
  round=0
  while kill -0 "$server" && [ "$round" -lt 50 ]; do
    round=$((round + 1))
    sleep 0.1
  done
  kill -KILL "$server"
fi

[ -n "$FOLDER" ] || exit 0
socket=$(cat "$FOLDER/pg/postmaster.pid" "$FOLDER/data/pgdata-native/postmaster.pid" 2>/dev/null | sed -n 5p)
name=${FOLDER##*/}
signal=QUIT
quiet=0
round=0
while [ "$quiet" -lt 10 ] && [ "$round" -lt 200 ]; do
  round=$((round + 1))
  [ "$round" -eq 100 ] && signal=KILL
  if pkill -"$signal" -f -- "-D .*/$name/"; then
    quiet=0
  else
    quiet=$((quiet + 1))
    rm -rf "$FOLDER"
  fi
  sleep 0.1
done
case $socket in */pgl-*) rm -rf "$socket" "$socket.log" ;; esac
