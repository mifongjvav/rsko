# Bash completion for rsko-cli.
# Install: source /path/to/rsko/tools/rsko-cli.bash
# Or copy to /usr/share/bash-completion/completions/rsko-cli

_rsko_cli_complete() {
    local cur prev cmd i
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD - 1]}"
    cmd=""

    for ((i = 1; i < COMP_CWORD; i++)); do
        case "${COMP_WORDS[i]}" in
            image | img | sixel | shader | glsl | ansi-test | wm)
                cmd="${COMP_WORDS[i]}"
                break
                ;;
        esac
    done

    if [[ -z "$cmd" ]]; then
        if [[ "$cur" == -* ]]; then
            COMPREPLY=($(compgen -W "-h --help -V --version" -- "$cur"))
        else
            COMPREPLY=($(compgen -W "image shader ansi-test wm" -- "$cur"))
        fi
        return
    fi

    if [[ "$prev" == --mode ]]; then
        COMPREPLY=($(compgen -W "auto full shadertoy" -- "$cur"))
        return
    fi
    case "$prev" in
        --width | --height | --scale | --id | --cols | --rows | --delete)
            return
            ;;
    esac

    case "$cmd" in
        image | img | sixel)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=($(compgen -W "--width --height --scale --no-dither -h --help" -- "$cur"))
            else
                COMPREPLY=($(compgen -f -- "$cur"))
            fi
            ;;
        shader | glsl)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=($(compgen -W "--id --cols --rows --mode --delete --clear -h --help" -- "$cur"))
            else
                COMPREPLY=($(compgen -f -- "$cur"))
            fi
            ;;
        ansi-test)
            COMPREPLY=($(compgen -W "--no-animation -h --help" -- "$cur"))
            ;;
        wm)
            COMPREPLY=($(compgen -W "on off toggle -h --help" -- "$cur"))
            ;;
    esac
}

complete -F _rsko_cli_complete rsko-cli
