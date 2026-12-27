#!/usr/bin/env bash
# ANSI / SGR / truecolor / synchronized-output visual test for rsko.
#
# Run inside rsko (after restarting the auto-started server so it uses the
# current binary):
#
#   ./tools/ansi-test.sh
#
# Use `clear` afterwards to remove the blinking text from the screen.

set -u

ESC=$'\e'
RESET="${ESC}[0m"

cleanup() {
    printf '\e[?25h\e[?2026l\e[?1049l\e[0m'
}
trap cleanup EXIT INT TERM

printf '%s\n' '== 16 colors (foreground) =='
for i in {0..7}; do printf '\e[3%dm %2d ' "$i" "$i"; done
printf '\n'
for i in {0..7}; do printf '\e[9%dm %2d ' "$i" "$i"; done
printf '\n\n%s\n' '== 16 colors (background) =='
for i in {0..7}; do printf '\e[4%dm %2d ' "$i" "$i"; done
printf '\n'
for i in {0..7}; do printf '\e[10%dm %2d ' "$i" "$i"; done
printf '\n'

printf '\n%s\n' '== 256 colors =='
for i in $(seq 16 231); do
    printf '\e[48;5;%dm  ' "$i"
    if [ $(( (i - 15) % 36 )) -eq 0 ]; then
        printf '%s\n' "$RESET"
    fi
done
for i in $(seq 232 255); do
    printf '\e[48;5;%dm  ' "$i"
done
printf '%s\n' "$RESET"

printf '\n%s\n' '== 24-bit truecolor =='
for x in $(seq 0 63); do
    r=$((x * 255 / 63))
    g=$((255 - r))
    b=$(((x * 4) % 256))
    printf '\e[48;2;%d;%d;%dm ' "$r" "$g" "$b"
done
printf '%s\n' "$RESET"
printf '\e[38;2;255;128;64mOrange truecolor foreground\e[0m  '
printf '\e[48;2;30;120;200m\e[38;2;255;255;255m blue background + white text \e[0m\n'
printf '\e[38:2::0:200:120mcolon form 38:2::r:g:b\e[0m  '
printf '\e[38:2:255:80:180mcolon form 38:2:r:g:b\e[0m\n'

printf '\n%s\n' '== SGR attributes =='
printf '\e[1mbold\e[0m \e[2mdim\e[0m \e[3mitalic\e[0m \e[7mreverse\e[0m \e[9mstrike\e[0m \e[53moverline\e[0m \e[8mhidden\e[0m\n'
printf 'underline: \e[4:1msingle\e[0m \e[4:2mdouble\e[0m \e[4:3mcurly\e[0m \e[4:4mdotted\e[0m \e[4:5mdashed\e[0m\n'
printf 'underline color: \e[4:1;58:2::255:60:60mred\e[0m \e[4:3;58:5:46mgreen\e[0m\n'
printf 'blink: \e[5;38;2;255;170;60mslow 1s\e[0m  \e[6;38;2;120;200;255mfast 0.5s\e[0m (set ui.text_blink_fade = true for smooth fade)\n'
printf 'script: x\e[73;38;2;255;170;60m2\e[0m, H\e[74;38;2;120;200;255m2\e[0mO (73 superscript / 74 subscript / 75 off)\n'

printf '\n%s\n' '== synchronized output 2026 (2s animation) =='
sleep 0.3
printf '\e[?1049h\e[?25l'
for frame in $(seq 0 59); do
    printf '\e[?2026h\e[H'
    printf 'Synchronized output test (CSI ? 2026 h/l)  frame %02d / 59\n' "$frame"
    printf 'Each frame is sent between 2026 h and 2026 l; it should update atomically.\n\n'
    pos=$((frame % 48))
    line=
    for c in $(seq 0 59); do
        if [ "$c" -ge "$pos" ] && [ "$c" -lt $((pos + 12)) ]; then
            line+="\e[48;2;255;150;50m \e[0m"
        else
            line+="\e[48;2;45;55;70m \e[0m"
        fi
    done
    printf '%b\n' "$line"
    printf '\nIf the bar/page flickers or tears, 2026 batching is not working.\n'
    printf '\e[?2026l'
    sleep 0.033
done
printf '\e[?25h\e[?1049l'

printf '\n%s\n' '== 2026 timeout fallback (150ms) =='
printf '\e[?2026h'
sleep 0.3
printf 'This line must appear although 2026 h is still active (timeout fallback).\n'
sleep 0.3
printf '\e[?2026l'

printf '%s\n' "$RESET"
printf '\nDone. Run `clear` to remove blinking text from the screen.\n'
trap - EXIT INT TERM
