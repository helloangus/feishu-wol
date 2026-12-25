"""Smoke-test source/release installation without changing the user's installation."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parent.parent


def check_shell_paths(temporary, command):
    # Isolate startup files and PATH from the developer/CI login environment.
    environment = {key: value for key, value in os.environ.items()
                   if key not in {"ZDOTDIR", "BASH_ENV", "ENV"}}
    environment["PATH"] = os.defpath
    probe = 'feishu-wol --version; wol --version; printf "%s\\n" "$PATH"'
    cases = [("bash", ".bash_profile"), ("bash", ".bash_login"),
             ("bash", ".profile"), ("sh", ".profile")]
    if shutil.which("zsh"):
        cases += [("zsh", ".zshrc"), ("zsh-custom", "zsh config/.zshrc")]
    for index, (shell, profile_name) in enumerate(cases):
        home = temporary / f"shell home {index}"
        home.mkdir()
        profile = home / profile_name
        profile.parent.mkdir(parents=True, exist_ok=True)
        # Preserve existing settings, including a missing trailing newline.
        original = "# existing user configuration"
        profile.write_text(original)
        shell_binary = shutil.which(shell.split("-")[0])
        env = dict(environment, HOME=str(home), SHELL=shell_binary)
        if shell == "zsh-custom":
            env["ZDOTDIR"] = str(profile.parent)
        first = subprocess.run(command, env=env, check=True, capture_output=True, text=True)
        assert 'export PATH="$HOME/.local/bin:$PATH"' in first.stdout
        startup_files = [profile]
        if shell == "bash":
            startup_files.append(home / ".bashrc")
        snapshot = {path: path.read_bytes() for path in startup_files}
        subprocess.run(command, env=env, check=True, capture_output=True)
        assert {path: path.read_bytes() for path in startup_files} == snapshot, \
            "Reinstall must not duplicate startup configuration"
        assert profile.read_text().startswith(original + "\n")
        # Source twice to check idempotence, then resolve both commands by name.
        result = subprocess.run([shell_binary, "-c", '. "$1"; . "$1"; ' + probe,
                                 "startup-check", str(profile)], env=env,
                                check=True, capture_output=True, text=True)
        lines = result.stdout.splitlines()
        assert lines[0].startswith("feishu-wol "), result
        assert lines[1].startswith("wol "), result
        assert lines[2].split(os.pathsep).count(str(home / ".local/bin")) == 1
        # Interactive shells must pick up the settings without manual sourcing.
        if shell.startswith("zsh"):
            startup = [shell_binary, "-d", "-i", "-c", probe]
        elif shell == "bash":
            startup = [shell_binary, "--noprofile", "-i", "-c", probe]
        else:
            continue
        result = subprocess.run(startup, env=env, check=True, capture_output=True, text=True)
        assert result.stdout.splitlines()[0].startswith("feishu-wol "), result
        assert result.stdout.splitlines()[1].startswith("wol "), result

    home = temporary / "existing path"
    home.mkdir()
    env = dict(environment, HOME=str(home), SHELL="/bin/bash",
               PATH=str(home / ".local/bin") + os.pathsep + os.defpath)
    result = subprocess.run(command, env=env, check=True, capture_output=True, text=True)
    assert not list(home.glob(".*rc")) and not (home / ".profile").exists()
    assert "update PATH first" not in result.stdout

    home = temporary / "unsupported shell"
    home.mkdir()
    env = dict(environment, HOME=str(home), SHELL="/bin/fish")
    result = subprocess.run(command, env=env, check=True, capture_output=True, text=True)
    assert "manually (/bin/fish)" in result.stdout
    assert not (home / ".profile").exists()

    home = temporary / "blocked startup file"
    home.mkdir()
    (home / ".zshrc").mkdir()
    env = dict(environment, HOME=str(home), SHELL="/bin/zsh")
    result = subprocess.run(command, env=env, check=True, capture_output=True, text=True)
    assert "Could not update" in result.stderr
    assert 'export PATH="$HOME/.local/bin:$PATH"' in result.stdout
    assert (home / ".local/bin/feishu-wol").is_file()


with tempfile.TemporaryDirectory(prefix="feishu-wol distribution ") as temporary:
    temporary = Path(temporary)
    home = temporary / "home with spaces"
    home.mkdir()
    environment = dict(os.environ, HOME=str(home), SHELL="/bin/sh")
    installed = home / ".local/bin"
    if len(sys.argv) == 2:
        archive = Path(sys.argv[1]).resolve()
        extracted = temporary / "extracted"
        extracted.mkdir()
        subprocess.run(["tar", "-xzf", str(archive), "-C", str(extracted)], check=True)
        package, = extracted.iterdir()
        assert {p.name for p in package.iterdir()} == {"feishu-wol", "wol", "README.md", "install.sh"}
        command = ["sh", str(package / "install.sh")]
    elif len(sys.argv) == 1:
        package = temporary / "build output"
        package.mkdir()
        for binary in ("feishu-wol", "wol"):
            shutil.copy2(root / "target/release" / binary, package / binary)
        command = ["sh", str(root / "scripts/install.sh"), str(package)]
    else:
        raise SystemExit("Usage: python3 scripts/test-distribution.py [archive.tar.gz]")
    # Reinstalling existing binaries must work as well as a first installation.
    for _ in range(2):
        subprocess.run(command, env=environment, check=True)
    check_shell_paths(temporary, command)
    shutil.rmtree(package)
    for binary in ("feishu-wol", "wol"):
        result = subprocess.run([str(installed / binary), "--version"], env=environment,
                                check=True, capture_output=True, text=True)
        assert result.stdout.startswith(binary + " "), result.stdout
        assert (installed / binary).stat().st_mode & 0o777 == 0o755
    assert not (home / ".config").exists(), "Installer must not configure or register services"
    # An incomplete package must fail before replacing an installed binary.
    before = (installed / "feishu-wol").read_bytes()
    partial = temporary / "incomplete"
    partial.mkdir()
    shutil.copy2(installed / "feishu-wol", partial / "feishu-wol")
    result = subprocess.run(["sh", str(root / "scripts/install.sh"), str(partial)],
                            env=environment, capture_output=True)
    assert result.returncode != 0
    assert (installed / "feishu-wol").read_bytes() == before
    print("Distribution installation passed: shell PATH setup, reinstall, paths with spaces, "
          "removed source, incomplete package")
