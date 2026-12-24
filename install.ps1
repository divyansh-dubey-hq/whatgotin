# Installs whatgotin on Windows.
#
# It downloads whatgotin.exe, checks it against SHA256SUMS and starts
# `whatgotin setup`, which shows everything it will change and asks first.
# The script itself only uses a temporary folder, and removes it at the end.
# To undo the setup: whatgotin remove whatgotin

# `irm | iex` runs this in your own session. The block keeps variables and settings
# inside it, and there is no `exit`, because that would close your terminal.
& {
    $ErrorActionPreference = 'Stop'
    # The progress bar makes downloads very slow in Windows PowerShell 5.1.
    $ProgressPreference = 'SilentlyContinue'

    $address = 'https://github.com/divyansh-dubey-hq/whatgotin/releases/latest/download'
    $file = 'whatgotin.exe'

    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'whatgotin: there is no download for 32-bit Windows.'
    }

    $folder = Join-Path ([IO.Path]::GetTempPath()) ('whatgotin-' + [IO.Path]::GetRandomFileName())
    $protocols = [Net.ServicePointManager]::SecurityProtocol
    try {
        # Old versions don't offer TLS 1.2 on their own, and GitHub asks for it.
        # 0 means that Windows chooses, which is best left alone.
        if ($protocols -ne 0) {
            [Net.ServicePointManager]::SecurityProtocol = $protocols -bor [Net.SecurityProtocolType]::Tls12
        }
        $null = New-Item -ItemType Directory -Path $folder

        Write-Host "whatgotin: downloading $file"
        foreach ($name in $file, 'SHA256SUMS') {
            try {
                Invoke-WebRequest -UseBasicParsing -Uri "$address/$name" -OutFile (Join-Path $folder $name)
            } catch {
                throw "whatgotin: could not download $address/$name ($($_.Exception.Message))"
            }
        }

        $expected = $null
        foreach ($line in Get-Content -LiteralPath (Join-Path $folder 'SHA256SUMS')) {
            # `sha256sum` puts a `*` before the name of a file it read as binary.
            $hash, $name = -split $line
            if ("$name" -eq $file -or "$name" -eq "*$file") { $expected = $hash }
        }
        if (-not $expected) {
            throw "whatgotin: $file is not listed in SHA256SUMS, so it was not started."
        }
        $program = Join-Path $folder $file
        if ((Get-FileHash -LiteralPath $program -Algorithm SHA256).Hash -ne $expected) {
            throw "whatgotin: the checksum of $file is wrong, so it was not started."
        }

        $arguments = @('setup')
        # Nobody can answer, for example in CI.
        $unattended = [Console]::IsInputRedirected
        if ($unattended) { $arguments += '--yes' }
        # What the program writes to stderr must not stop this script.
        $ErrorActionPreference = 'Continue'
        & $program @arguments
        $code = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'

        if ($code -ne 0) {
            # A person has read why. Something automatic has to see that it failed.
            if ($unattended) { throw "whatgotin: setup failed with exit code $code." }
            return
        }
        # So that you can go on in this terminal. New ones get the PATH from Windows.
        $place = Join-Path $env:LOCALAPPDATA 'Programs\whatgotin'
        if ((Test-Path -LiteralPath (Join-Path $place $file)) -and ($env:Path -split ';') -notcontains $place) {
            $env:Path = $env:Path.TrimEnd(';') + ';' + $place
            Write-Host 'whatgotin: you can use it in this terminal right away.'
        }
    } finally {
        [Net.ServicePointManager]::SecurityProtocol = $protocols
        # A virus scanner can hold on to the file. That is no reason to fail.
        try { Remove-Item -LiteralPath $folder -Recurse -Force } catch {}
    }
}
