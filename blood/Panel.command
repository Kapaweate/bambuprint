#!/bin/zsh -f
# Browse bundled examples with the compiled Blood binary next to this script.
emulate -L zsh
setopt no_aliases
root=${0:A:h}
viewer="$root/panel"
samples="$root/examples/snapshots.jsonl"
if [[ ! -x $viewer || ! -r $samples ]]; then
    print -ru2 -- 'Build the panel binary first and keep the examples folder beside it.'
    exit 1
fi
if (( $# > 0 )) || [[ ! -t 0 || ! -t 1 || $TERM == dumb ]]; then
    exec "$viewer" "$@" < "$samples"
fi

rows=()
while IFS= read -r row; do rows+=("$row"); done < "$samples"
integer index=1 total=${#rows} json=0
restore_terminal() { printf '\033[0m\033[?25h\033[?1049l' }
trap restore_terminal EXIT
trap 'exit 0' HUP INT TERM
printf '\033[?1049h\033[?25l'
while true; do
    printf '\033[H\033[2J\n'
    print -r -- "  SIMULATED EXAMPLE     $index / $total"
    print
    if (( json )); then
        "$viewer" --json <<< "$rows[index]" || exit 1
    elif [[ -n "$NO_COLOR" ]]; then
        "$viewer" <<< "$rows[index]" || exit 1
    else
        "$viewer" --color <<< "$rows[index]" || exit 1
    fi
    print
    print -r -- '  ← →  browse     1–7  jump     j  JSON     q  quit'
    read -rsk 1 key || break
    if [[ $key == $'\e' ]]; then
        read -rsk 1 -t 0.15 part || continue
        [[ $part == '[' || $part == 'O' ]] || continue
        read -rsk 1 -t 0.15 key || continue
    fi
    case "$key" in
        q|Q) break ;;
        [1-7]) index=$key ;;
        j|J) (( json = 1 - json )) ;;
        D|A|h|p) (( index = (index + total - 2) % total + 1 )) ;;
        C|B|l|n|' '|$'\n') (( index = index % total + 1 )) ;;
    esac
done
