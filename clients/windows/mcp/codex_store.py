"""Launch Freefall v0.2 using the signed Windows Store Codex CLI. No credentials handled here."""

import os
import subprocess
from pathlib import Path

from freefall.providers import chatgpt

CHECK = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$env:PSModulePath = "$PSHOME\Modules"
$p = Get-AppxPackage -Name OpenAI.Codex | Where-Object { $_.PackageFamilyName -eq 'OpenAI.Codex_2p2nqsd0c76g0' -and $_.SignatureKind -eq 'Store' -and $_.Status -eq 'Ok' }
if (@($p).Count -ne 1 -or $p.InstallLocation -notlike 'C:\Program Files\WindowsApps\OpenAI.Codex_*') { throw 'No trusted Store package' }
$file = Join-Path $p.InstallLocation 'app\resources\codex.exe'
$trusted = @('S-1-5-18','S-1-5-32-544','S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
$sid = [Security.Principal.SecurityIdentifier]
foreach ($path in @($file,(Split-Path $file),(Split-Path (Split-Path $file)), $p.InstallLocation)) {
    if ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected link' }
    $acl = Get-Acl -LiteralPath $path
    if ($acl.GetOwner($sid).Value -notin $trusted) {throw 'Untrusted owner'}
    if (!$acl.Access) {throw 'Missing ACL'}
    foreach ($ace in $acl.GetAccessRules($true, $true, $sid)) {
        if ($ace.AccessControlType -eq 'Allow' -and $ace.IdentityReference.Value -notin $trusted -and ([int]$ace.FileSystemRights -band 0x500D0156)) {throw "Untrusted write access: $path"}
    }
}
$sig = Get-AuthenticodeSignature -LiteralPath $file
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notlike 'CN="OpenAI OpCo, LLC",*') { throw 'Invalid Codex signature' }
$file
"""


def resolve():
    ps = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
    check = subprocess.run(
        [ps, "-NoProfile", "-NonInteractive", "-Command", CHECK],
        check=False,
        capture_output=True,
        timeout=35,
        creationflags=subprocess.CREATE_NO_WINDOW,
    )
    if check.returncode:
        raise RuntimeError(check.stderr.decode("utf-8", errors="replace")[:550])
    path = Path(check.stdout.decode("ascii").strip())
    if not path.is_absolute() or path.name != "codex.exe" or not path.is_file():
        raise RuntimeError("Invalid Codex executable")
    return str(path)


def configure():
    exe = resolve()

    # Bind only the executable already checked by Store identity, ACL and signature.
    def store_cli(config=None, env=None, home=None):
        return exe

    def windows_env(codex, env=None, home=None):
        if codex != exe:
            raise RuntimeError("Unexpected CLI path")
        keep = chatgpt._ENV_KEEP | {
            "USERPROFILE",
            "SYSTEMROOT",
            "WINDIR",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
            "USERNAME",
            "HOMEDRIVE",
            "HOMEPATH",
            "PROGRAMDATA",
            "PROGRAMFILES",
        }
        out = {k: v for k, v in (os.environ if env is None else env).items() if k in keep}
        out["PATH"] = str(Path(exe).parent) + r";C:\Windows\System32"
        # Windows Store CLI may not inherit the proxy used by the desktop app.
        import contextlib
        import re
        import winreg

        if "HTTPS_PROXY" not in out:
            with (
                contextlib.suppress(FileNotFoundError),
                winreg.OpenKey(
                    winreg.HKEY_CURRENT_USER,
                    r"Software\Microsoft\Windows\CurrentVersion\Internet Settings",
                ) as key,
            ):
                if winreg.QueryValueEx(key, "ProxyEnable")[0]:
                    proxy = winreg.QueryValueEx(key, "ProxyServer")[0]
                    if re.fullmatch(r"(127\.0\.0\.1|localhost):[0-9]{1,5}", proxy):
                        out["HTTPS_PROXY"] = "http://" + proxy
                        out["NO_PROXY"] = "localhost,127.0.0.1,::1"
        return out

    chatgpt.find_codex = store_cli
    chatgpt.child_env = windows_env
    if chatgpt.login_status(exe) != "chatgpt":
        raise RuntimeError("Sign in to Codex with ChatGPT first.")

    return exe
