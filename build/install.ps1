# Installs opendb for the current user on Windows, without administrator rights:
#
#   irm https://<site>/install.ps1 | iex
#
# Each version is kept in %LOCALAPPDATA%\opendb\versions\<version>: switching to another one never cuts a running
# command, and the previous one stays to go back to it (opendb self-update --rollback). Older ones are removed.
#
# Variables: OPENDB_VERSION (a given version rather than the latest), OPENDB_RELEASES_URL (where to download from),
# OPENDB_INSTALL_DIR (%LOCALAPPDATA%\opendb), OPENDB_ARCHIVE (a zip already downloaded, to try a version),
# OPENDB_ROLLBACK=1 (go back to the previous version), OPENDB_UNINSTALL=1 (remove opendb, which "opendb uninstall"
# asks for), with OPENDB_PURGE=1 (its data in %USERPROFILE%\.opendb, or OPENDB_HOME, too) and OPENDB_YES=1 (without
# asking first).
#
# The file holds ASCII only, which Windows PowerShell decodes alike however it reads it: the accents of the messages
# are written \u00e9 and restored when they are shown.
#
# It also runs through "irm | iex": it never calls exit, which would close the window of the user, and throws its
# errors. Everything happens in a block, so that nothing is left in the session of the user.

& {
    $ErrorActionPreference = 'Stop'
    # The progress bar slows the downloads of Windows PowerShell down a lot.
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $releases = if ($env:OPENDB_RELEASES_URL) { $env:OPENDB_RELEASES_URL.TrimEnd('/') } else { 'https://github.com/audmbag/opendb/releases' }
    $installDir = if ($env:OPENDB_INSTALL_DIR) { $env:OPENDB_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'opendb' }
    $versionsDir = Join-Path $installDir 'versions'
    $current = Join-Path $installDir 'current'
    $previous = Join-Path $installDir 'previous'
    $binDir = Join-Path $installDir 'bin'
    $archiveName = 'opendb-windows-x86_64.zip'

    # A message in French: the template is unescaped, never the values, which may be paths full of backslashes.
    function Say([string] $template) {
        Write-Host ([regex]::Unescape($template) -f $args)
    }

    function Fail([string] $template) {
        throw ('opendb : ' + ([regex]::Unescape($template) -f $args))
    }

    # The folder a junction leads to, or $null.
    function Get-JunctionTarget([string] $path) {
        if (-not (Test-Path -LiteralPath $path)) { return $null }
        $target = (Get-Item -LiteralPath $path -Force).Target
        if ($target -is [array]) { $target = $target[0] }
        return $target
    }

    # A junction is removed with rmdir: Remove-Item would also delete the version it leads to.
    function Set-Junction([string] $path, [string] $target) {
        if (Test-Path -LiteralPath $path) { cmd /c rmdir "$path" | Out-Null }
        New-Item -ItemType Junction -Path $path -Target $target | Out-Null
    }

    # The opendb command of bin\, which stays the same from one version to the next. It runs the binary of the
    # version itself: replaced by an update, the file of the version that runs stays where it is. The rest of the line
    # is read with the call: the file can be rewritten while it runs, by an update. It ends with "call exit /b
    # %%errorlevel%%", nothing after it: a bare "exit /b" after "&" always gives 0 to the program that ran opendb.
    function Write-Shim([string] $target) {
        $shim = "@echo off`r`n`"$target\opendb.exe`" %* & call exit /b %%errorlevel%%`r`n"
        [IO.File]::WriteAllText((Join-Path $binDir 'opendb.cmd'), $shim, [Text.Encoding]::ASCII)
    }

    function Get-Sha256([string] $path) {
        $stream = [IO.File]::OpenRead($path)
        try {
            $sha256 = [Security.Cryptography.SHA256]::Create()
            return [BitConverter]::ToString($sha256.ComputeHash($stream))
        } finally {
            $stream.Dispose()
        }
    }

    # Puts the files of a version in the folder it already has, only those missing or different, and gives their count.
    # The opendb that runs "opendb self-update" lives there, and Windows refuses to remove a running program: removing
    # the folder first left nothing else of it. A file that is replaced moves aside, which Windows allows, and goes with
    # the next update when it still runs.
    function Update-Version([string] $source, [string] $target) {
        $aside = Join-Path $versionsDir ".replaced-$PID"
        $replaced = 0
        foreach ($file in Get-ChildItem -LiteralPath $source -Recurse -File -Force) {
            $name = $file.FullName.Substring($source.Length).TrimStart('\')
            $path = Join-Path $target $name
            if (Test-Path -LiteralPath $path -PathType Leaf) {
                if ((Get-Item -LiteralPath $path -Force).Length -eq $file.Length -and (Get-Sha256 $path) -eq (Get-Sha256 $file.FullName)) { continue }
                New-Item -ItemType Directory -Force -Path $aside | Out-Null
                Move-Item -LiteralPath $path -Destination (Join-Path $aside $replaced)
            }
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
            Move-Item -LiteralPath $file.FullName -Destination $path
            $replaced++
        }
        return $replaced
    }

    # The PATH of the user as the registry keeps it, its %...% variables as they are written.
    function Get-UserPath {
        return [string] (Get-Item -LiteralPath 'registry::HKEY_CURRENT_USER\Environment').GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    }

    # [Environment]::SetEnvironmentVariable would write the PATH as a plain text, whose %...% variables Windows no longer
    # reads. It is only called for a variable set then removed, which tells the open programs that the PATH changed.
    function Set-UserPath([string] $path) {
        Set-ItemProperty -LiteralPath 'registry::HKEY_CURRENT_USER\Environment' -Name Path -Value $path -Type ExpandString
        $signal = "opendb-$PID"
        [Environment]::SetEnvironmentVariable($signal, '1', 'User')
        [Environment]::SetEnvironmentVariable($signal, [NullString]::Value, 'User')
    }

    function Install-Opendb([bool] $Rollback) {
        if ($Rollback) {
            $back = Get-JunctionTarget $previous
            if (-not $back -or -not (Test-Path -LiteralPath $back)) { Fail "aucune version pr\u00e9c\u00e9dente \u00e0 retrouver." }
            $now = Get-JunctionTarget $current
            Set-Junction $current $back
            if ($now) { Set-Junction $previous $now }
            Write-Shim $back
            Say "opendb revient \u00e0 la version {0}." (Get-Content -LiteralPath (Join-Path $back 'VERSION') -First 1)
            return
        }

        if ([Environment]::Is64BitOperatingSystem -eq $false) { Fail "opendb demande une version 64 bits de Windows." }

        $work = Join-Path ([IO.Path]::GetTempPath()) "opendb-$PID"
        New-Item -ItemType Directory -Force -Path $work | Out-Null

        try {
            $archive = Join-Path $work $archiveName

            if ($env:OPENDB_ARCHIVE) {
                Copy-Item -LiteralPath $env:OPENDB_ARCHIVE -Destination $archive
                $sums = Join-Path (Split-Path -Parent $env:OPENDB_ARCHIVE) 'SHA256SUMS'
            } else {
                $base = if ($env:OPENDB_VERSION) { "$releases/download/$($env:OPENDB_VERSION)" } else { "$releases/latest/download" }
                Say "T\u00e9l\u00e9chargement de {0}..." $archiveName
                try {
                    Invoke-WebRequest -UseBasicParsing -Uri "$base/$archiveName" -OutFile $archive
                    $sums = Join-Path $work 'SHA256SUMS'
                    Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $sums
                } catch {
                    Fail "impossible de t\u00e9l\u00e9charger {0}/{1} ({2})" $base $archiveName $_.Exception.Message
                }
            }

            if (Test-Path -LiteralPath $sums) {
                $line = Get-Content -LiteralPath $sums | Where-Object { $_ -match "\s\*?$([regex]::Escape($archiveName))$" } | Select-Object -First 1
                if (-not $line) { Fail "{0} est absent de SHA256SUMS." $archiveName }
                $expected = ($line -split '\s+')[0].ToLower()
                $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash.ToLower()
                if ($actual -ne $expected) { Fail "la somme de contr\u00f4le de {0} ne correspond pas : t\u00e9l\u00e9chargement corrompu ou modifi\u00e9." $archiveName }
            } elseif (-not $env:OPENDB_ARCHIVE) {
                Fail "la liste des sommes de contr\u00f4le est introuvable."
            }

            # Expand-Archive of Windows PowerShell takes minutes over thousands of small files: .NET takes seconds.
            Say "D\u00e9compression..."
            $unpacked = Join-Path $work 'unpacked'
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [IO.Compression.ZipFile]::ExtractToDirectory($archive, $unpacked)

            $version = (Get-Content -LiteralPath (Join-Path $unpacked 'VERSION') -First 1).Trim()
            $target = Join-Path $versionsDir $version

            New-Item -ItemType Directory -Force -Path $versionsDir, $binDir | Out-Null
            $now = Get-JunctionTarget $current
            # The same version again repairs it: the previous version stays the previous one.
            $reinstall = $now -and ($now.TrimEnd('\') -eq $target)
            $replaced = $null

            if (Test-Path -LiteralPath $target) {
                $replaced = Update-Version $unpacked $target
            } else {
                Move-Item -LiteralPath $unpacked -Destination $target
            }

            Set-Junction $current $target
            if ($now -and -not $reinstall -and (Test-Path -LiteralPath $now)) { Set-Junction $previous $now }
            Write-Shim $target

            # Only the current version and the previous one are kept.
            $kept = @($target, (Get-JunctionTarget $previous)) | Where-Object { $_ }
            Get-ChildItem -LiteralPath $versionsDir -Directory | Where-Object { $kept -notcontains $_.FullName } | ForEach-Object {
                Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue
            }

            $userPath = Get-UserPath
            if (-not (($userPath -split ';') -contains $binDir)) {
                Set-UserPath ((@($binDir, $userPath) | Where-Object { $_ }) -join ';')
                $env:Path = "$binDir;$env:Path"
                Say "{0} est ajout\u00e9 \u00e0 votre PATH : ouvrez un nouveau terminal pour l'utiliser." $binDir
            }

            if ($reinstall -and $replaced -eq 0) {
                Say "opendb {0} est d\u00e9j\u00e0 \u00e0 jour, dans {1}." $version $target
            } elseif ($reinstall) {
                Say "opendb {0} est r\u00e9par\u00e9 dans {1} ({2} fichiers remis en place)." $version $target $replaced
            } else {
                Say "opendb {0} est install\u00e9 dans {1}." $version $target
            }
            Say "Lancez \u00ab opendb serve \u00bb pour ouvrir l'interface web, ou \u00ab opendb \u00bb pour lister ses commandes."
        } finally {
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    # Removes what Install-Opendb put in place, and nothing else: OPENDB_INSTALL_DIR may name a folder holding other
    # files. The data of the user stay, unless asked otherwise: they hold the key decrypting the saved passwords.
    function Uninstall-Opendb([bool] $Purge, [bool] $Confirmed) {
        $dataDir = if ($env:OPENDB_HOME) { $env:OPENDB_HOME } else { Join-Path $env:USERPROFILE '.opendb' }
        $now = Get-JunctionTarget $current
        if (-not $now -and -not (Test-Path -LiteralPath $versionsDir)) { Fail "opendb n'est pas install\u00e9 dans {0}." $installDir }

        # Windows keeps the files of a running program: half of the folder would be removed, the rest would stay. The
        # opendb that runs this script, for "opendb uninstall", ends with it.
        $launcher = if ($env:OPENDB_ROOT) { (Get-CimInstance Win32_Process -Filter "ProcessId = $PID").ParentProcessId } else { $null }
        $running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $launcher -and $_.Path -and $_.Path.StartsWith("$versionsDir\", [StringComparison]::OrdinalIgnoreCase) })
        if ($running.Count -gt 0) {
            Fail "opendb tourne encore (processus {0}) : arr\u00eatez \u00ab opendb serve \u00bb et les clients MCP qui le lancent, puis recommencez." (($running | ForEach-Object { $_.Id }) -join ', ')
        }

        $version = if ($now -and (Test-Path -LiteralPath (Join-Path $now 'VERSION'))) { (Get-Content -LiteralPath (Join-Path $now 'VERSION') -First 1).Trim() } else { '' }
        Say "opendb {0} va \u00eatre d\u00e9sinstall\u00e9 :" $version
        Say "  - le programme, dans {0}" $installDir
        Say "  - la commande opendb, retir\u00e9e de votre PATH ({0})" $binDir
        if ($Purge) {
            Say "  - vos donn\u00e9es, dans {0} : connexions, conversations, r\u00e9glages et cl\u00e9 de chiffrement" $dataDir
        } else {
            Say "Vos donn\u00e9es restent dans {0} (opendb uninstall --purge les retire aussi)." $dataDir
        }

        if (-not $Confirmed) {
            $answer = "$(Read-Host 'Continuer ? [o/N]')".Trim()
            if (@('o', 'oui', 'y', 'yes') -notcontains $answer) {
                Say "Rien n'a \u00e9t\u00e9 retir\u00e9."
                return
            }
        }

        # The junctions first: Remove-Item would follow them into the versions.
        foreach ($junction in @($current, $previous)) {
            if (Test-Path -LiteralPath $junction) { cmd /c rmdir "$junction" | Out-Null }
        }
        $quote = { param([string] $text) "'" + ($text -replace "'", "''") + "'" }
        $removal = @(
            "foreach (`$folder in @($(& $quote $versionsDir), $(& $quote $binDir))) { if (Test-Path -LiteralPath `$folder) { Remove-Item -LiteralPath `$folder -Recurse -Force } }"
            "if ((Test-Path -LiteralPath $(& $quote $installDir)) -and -not (Get-ChildItem -LiteralPath $(& $quote $installDir) -Force | Select-Object -First 1)) { Remove-Item -LiteralPath $(& $quote $installDir) -Force }"
        ) -join "`n"
        # Run by "opendb uninstall", the opendb of the version runs until this script ends, and the cmd started for
        # opendb.cmd of bin\ opens it again once it has: removed now, they would end it on "The batch file cannot be
        # found" and a failure. They go once both have quit, by a process of their own. An interactive cmd runs
        # opendb.cmd itself, and quits only with its window: it is not waited for. Run by "irm | iex", nothing of opendb
        # runs: everything goes now.
        if ($launcher) {
            $waited = @($launcher)
            $parentId = (Get-CimInstance Win32_Process -Filter "ProcessId = $launcher").ParentProcessId
            $parent = if ($parentId) { Get-CimInstance Win32_Process -Filter "ProcessId = $parentId" } else { $null }
            if ($parent -and $parent.CommandLine -match 'opendb\.cmd') { $waited += $parent.ProcessId }
            $script = "Wait-Process -Id $($waited -join ', ') -ErrorAction SilentlyContinue`n$removal"
            Start-Process -FilePath powershell -WindowStyle Hidden -ArgumentList '-NoProfile', '-EncodedCommand', ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script)))
        } else {
            Invoke-Expression $removal
        }

        $entries = @(((Get-UserPath) -split ';') | Where-Object { $_ })
        $kept = @($entries | Where-Object { $_.TrimEnd('\') -ne $binDir.TrimEnd('\') })
        if ($kept.Count -ne $entries.Count) { Set-UserPath ($kept -join ';') }

        if ($Purge -and (Test-Path -LiteralPath $dataDir)) { Remove-Item -LiteralPath $dataDir -Recurse -Force }

        Say "opendb est d\u00e9sinstall\u00e9."
        Say "Si un client MCP (Claude Code, Cursor...) lance opendb, retirez-le aussi de sa configuration."
    }

    if (($args -contains '-Uninstall') -or $env:OPENDB_UNINSTALL -eq '1') {
        Uninstall-Opendb -Purge (($args -contains '-Purge') -or $env:OPENDB_PURGE -eq '1') -Confirmed (($args -contains '-Yes') -or $env:OPENDB_YES -eq '1')
        return
    }

    Install-Opendb -Rollback (($args -contains '-Rollback') -or $env:OPENDB_ROLLBACK -eq '1')
} @args
