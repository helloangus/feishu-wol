#!/bin/sh
# Install either an extracted release (no arguments) or a Cargo output directory.
set -eu

script_directory=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
source_directory=${1:-$script_directory}
if [ "$#" -gt 1 ]; then
    echo "Usage: sh install.sh [binary-directory]" >&2
    exit 1
fi
: "${HOME:?HOME must be set}"
destination_directory="$HOME/.local/bin"

# Check both files before replacing either installed command.
for binary in feishu-wol wol; do
    if [ ! -f "$source_directory/$binary" ] || [ ! -x "$source_directory/$binary" ]; then
        echo "Missing executable: $source_directory/$binary" >&2
        exit 1
    fi
done
mkdir -p "$destination_directory"
temporary_directory=$(mktemp -d "$destination_directory/.feishu-wol-install.XXXXXX")
trap 'rm -rf "$temporary_directory"' EXIT HUP INT TERM
for binary in feishu-wol wol; do
    cp "$source_directory/$binary" "$temporary_directory/$binary"
    chmod 755 "$temporary_directory/$binary"
done
for binary in feishu-wol wol; do
    mv -f "$temporary_directory/$binary" "$destination_directory/$binary"
done
printf 'Installed commands in %s\n' "$destination_directory"

add_path_to_profile() {
    profile=$1
    marker='# feishu-wol: add user commands to PATH'
    if [ -f "$profile" ] && grep -Fqx "$marker" "$profile"; then
        return
    fi
    if mkdir -p "$(dirname -- "$profile")" && cat >> "$profile" <<'EOF'

# feishu-wol: add user commands to PATH
case ":${PATH:-}:" in
    *:"$HOME/.local/bin":*) ;;
    *) export PATH="$HOME/.local/bin${PATH:+:$PATH}" ;;
esac
EOF
    then
        printf 'Added PATH configuration to %s\n' "$profile"
    else
        printf 'Could not update %s; add ~/.local/bin to your shell PATH manually.\n' "$profile" >&2
    fi
}

case ":${PATH:-}:" in
    *:"$destination_directory":*) ;;
    *)
        # SHELL identifies the user's shell; this installer itself runs under sh.
        user_shell=${SHELL:-sh}
        case "${user_shell##*/}" in
            zsh) add_path_to_profile "${ZDOTDIR:-$HOME}/.zshrc" ;;
            bash)
                add_path_to_profile "$HOME/.bashrc"
                # Login bash reads only the first existing file in this order.
                if [ -f "$HOME/.bash_profile" ]; then
                    add_path_to_profile "$HOME/.bash_profile"
                elif [ -f "$HOME/.bash_login" ]; then
                    add_path_to_profile "$HOME/.bash_login"
                else
                    add_path_to_profile "$HOME/.profile"
                fi
                ;;
            sh|dash|ksh) add_path_to_profile "$HOME/.profile" ;;
            *) printf 'Add ~/.local/bin to your shell PATH manually (%s).\n' "$user_shell" ;;
        esac
        printf '\nTo use the commands in this terminal, update PATH first (bash/zsh/sh):\n'
        printf '  export PATH="$HOME/.local/bin:$PATH"\n\n'
        ;;
esac
printf 'Next: feishu-wol configure\n'
printf 'Then: feishu-wol register-service\n'
printf 'Settings are stored in ~/.config/feishu-wol/config.json; MAC and broadcast IP must be configured.\n'
