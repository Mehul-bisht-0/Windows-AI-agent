# cmux PowerShell module — the Windows replacement for macOS's AppleScript suite.
#
# ADR 0004 decision 1: a PowerShell module over the CLI, not a COM object. The CLI already carries
# the frozen verb contract, the socket auth and the ref format, so a second binding would be a second
# place for them to drift. This module's job is to make that surface *PowerShell-shaped*:
#
#   - approved Verb-Noun names, so `Get-Command -Module Cmux` and tab-completion work
#   - JSON decoded into objects, so results pipe (`Get-CmuxPane | Where-Object ...`)
#   - pipeline binding by property name, so `Get-CmuxPane | Close-CmuxPane` works
#   - CLI failures become terminating errors, not silent non-zero exits
#
# The sdef verb set it must cover — new window/tab, split, focus, close, input text, perform action —
# is listed against each cmdlet below.

# Targets **Windows PowerShell 5.1**, which ships with every supported Windows, rather than
# PowerShell 7, which must be installed. On macOS the AppleScript suite this replaces is always
# present; an automation surface that first requires a runtime install would not be an equivalent
# substitution. That rules out PS7-only syntax here — notably the ternary operator and
# `ConvertFrom-Json -Depth`.

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Resolved once per session. Override with CMUX_CLI for a dev build.
$script:CmuxExe = $null

function Resolve-CmuxExe {
    <#
    .SYNOPSIS
    Locate cmux.exe, preferring an explicit override.
    #>
    if ($script:CmuxExe) { return $script:CmuxExe }

    if ($env:CMUX_CLI -and (Test-Path -LiteralPath $env:CMUX_CLI)) {
        $script:CmuxExe = (Resolve-Path -LiteralPath $env:CMUX_CLI).Path
        return $script:CmuxExe
    }

    $onPath = Get-Command -Name 'cmux' -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($onPath) {
        $script:CmuxExe = $onPath.Source
        return $script:CmuxExe
    }

    throw "cmux.exe not found. Put it on PATH, or set `$env:CMUX_CLI to its full path."
}

function Expand-CmuxCollection {
    <#
    .SYNOPSIS
    Unwrap a single-collection response envelope.

    .DESCRIPTION
    List verbs answer `{"panes":[...]}` / `{"windows":[...]}` rather than a bare array, so the
    object must be unwrapped or `@(Get-CmuxPane).Count` reports 1 for any number of panes. Only a
    lone collection property is unwrapped; a richer object is passed through untouched.
    #>
    param([Parameter(ValueFromPipeline)] $InputObject, [string] $Property)
    process {
        if ($null -eq $InputObject) { return }
        if ($Property -and ($InputObject.PSObject.Properties.Name -contains $Property)) {
            # Emit the elements, NOT the array. A unary `,` here would hand the pipeline one array
            # object, so `Get-CmuxPane | ForEach-Object` would see a single item and
            # `@(Get-CmuxPane).Count` would report 1 regardless of how many panes exist.
            # An empty collection correctly emits nothing, which `@(...)` counts as 0.
            foreach ($item in @($InputObject.$Property)) { $item }
            return
        }
        $InputObject
    }
}

function Invoke-CmuxCli {
    <#
    .SYNOPSIS
    Run the cmux CLI and return decoded JSON.

    .DESCRIPTION
    Always passes --json. A non-zero exit becomes a terminating error carrying the CLI's own stderr,
    so a failed call cannot be mistaken for an empty result.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory, ValueFromRemainingArguments)]
        [string[]] $Arguments,

        # Some verbs legitimately print nothing; do not try to parse their output.
        [switch] $NoOutput
    )

    $exe = Resolve-CmuxExe
    $argv = @('--json') + $Arguments

    Write-Verbose "cmux $($argv -join ' ')"

    # Capture streams separately so stderr can be reported verbatim on failure.
    $stdoutFile = [System.IO.Path]::GetTempFileName()
    $stderrFile = [System.IO.Path]::GetTempFileName()
    try {
        $process = Start-Process -FilePath $exe -ArgumentList $argv -NoNewWindow -Wait -PassThru `
            -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile
        $stdout = Get-Content -LiteralPath $stdoutFile -Raw -ErrorAction SilentlyContinue
        $stderr = Get-Content -LiteralPath $stderrFile -Raw -ErrorAction SilentlyContinue

        if ($process.ExitCode -ne 0) {
            $detail = if ($stderr) { $stderr.Trim() } else { $stdout }
            throw "cmux $($Arguments -join ' ') failed (exit $($process.ExitCode)): $detail"
        }

        if ($NoOutput -or [string]::IsNullOrWhiteSpace($stdout)) { return }

        try {
            # No -Depth: that parameter is PowerShell 6+, and 5.1 does not limit input depth.
            # This module targets 5.1 deliberately — see the header note.
            $stdout | ConvertFrom-Json
        } catch {
            # A verb that prints plain text is not an error; hand it back as-is.
            $stdout.Trim()
        }
    } finally {
        Remove-Item -LiteralPath $stdoutFile, $stderrFile -ErrorAction SilentlyContinue
    }
}

function Test-CmuxConnection {
    <#
    .SYNOPSIS
    Check that a cmux instance is reachable. sdef: (connectivity probe)
    .EXAMPLE
    if (Test-CmuxConnection) { New-CmuxWorkspace -Name build }
    #>
    [CmdletBinding()]
    [OutputType([bool])]
    param()
    try {
        Invoke-CmuxCli -Arguments 'ping' | Out-Null
        $true
    } catch {
        Write-Verbose "ping failed: $_"
        $false
    }
}

function Get-CmuxCapability {
    <#
    .SYNOPSIS
    The methods this cmux advertises. sdef: (introspection)
    #>
    [CmdletBinding()]
    param()
    Invoke-CmuxCli -Arguments 'capabilities'
}

function Get-CmuxWindow {
    <# .SYNOPSIS List windows. sdef: window #>
    [CmdletBinding()]
    param()
    Invoke-CmuxCli -Arguments 'list-windows' | Expand-CmuxCollection -Property 'windows'
}

function Get-CmuxPane {
    <#
    .SYNOPSIS
    List panes. sdef: (pane enumeration)
    .EXAMPLE
    Get-CmuxPane | Where-Object { $_.id -ne (Get-CmuxPane -Current).id } | Close-CmuxPane
    #>
    [CmdletBinding()]
    param(
        # Return only the focused pane.
        [switch] $Current
    )
    if ($Current) {
        Invoke-CmuxCli -Arguments 'current-surface'
    } else {
        Invoke-CmuxCli -Arguments 'list-panes' | Expand-CmuxCollection -Property 'panes'
    }
}

function Get-CmuxSurface {
    <# .SYNOPSIS List surfaces (tabs). sdef: tab #>
    [CmdletBinding()]
    param([switch] $Current)
    if ($Current) {
        Invoke-CmuxCli -Arguments 'current-surface'
    } else {
        Invoke-CmuxCli -Arguments 'list-surfaces' | Expand-CmuxCollection -Property 'surfaces'
    }
}

function Get-CmuxWorkspace {
    <# .SYNOPSIS The current workspace. sdef: tab (a workspace is the macOS "tab") #>
    [CmdletBinding()]
    param()
    Invoke-CmuxCli -Arguments 'current-workspace'
}

function New-CmuxWorkspace {
    <#
    .SYNOPSIS
    Create a workspace. sdef: make new tab
    .EXAMPLE
    New-CmuxWorkspace -Name api
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Position = 0)]
        [string] $Name
    )
    $argv = @('new-workspace')
    if ($Name) { $argv += @('--name', $Name) }
    $target = if ($Name) { $Name } else { 'workspace' }
    if ($PSCmdlet.ShouldProcess($target, 'create')) {
        Invoke-CmuxCli -Arguments $argv
    }
}

function New-CmuxSplit {
    <#
    .SYNOPSIS
    Split a pane. sdef: split
    .DESCRIPTION
    The same socket path the split keyboard shortcut uses — ADR 0003 constraint (b) requires one
    implementation for both entry points, so a script and a keypress cannot diverge.
    .EXAMPLE
    New-CmuxSplit -Direction right
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Position = 0)]
        [ValidateSet('right', 'left', 'up', 'down')]
        [string] $Direction = 'right',

        [Parameter(ValueFromPipelineByPropertyName)]
        [Alias('id')]
        [string] $PaneId
    )
    process {
        $argv = @('new-split', $Direction)
        if ($PaneId) { $argv += @('--pane', $PaneId) }
        $target = if ($PaneId) { $PaneId } else { 'focused pane' }
        if ($PSCmdlet.ShouldProcess($target, "split $Direction")) {
            Invoke-CmuxCli -Arguments $argv
        }
    }
}

function New-CmuxPane {
    <# .SYNOPSIS Create a pane. sdef: make new pane #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [ValidateSet('right', 'left', 'up', 'down')]
        [string] $Direction = 'right'
    )
    if ($PSCmdlet.ShouldProcess('pane', "create $Direction")) {
        Invoke-CmuxCli -Arguments @('new-pane', $Direction)
    }
}

function Set-CmuxFocus {
    <#
    .SYNOPSIS
    Focus a pane, surface, window, or a direction. sdef: focus
    .EXAMPLE
    Set-CmuxFocus -Direction left
    .EXAMPLE
    Get-CmuxPane | Select-Object -Last 1 | Set-CmuxFocus
    #>
    [CmdletBinding(SupportsShouldProcess, DefaultParameterSetName = 'Pane')]
    param(
        [Parameter(ParameterSetName = 'Pane', Position = 0, ValueFromPipelineByPropertyName)]
        [Alias('id')]
        [string] $PaneId,

        [Parameter(ParameterSetName = 'Surface', ValueFromPipelineByPropertyName)]
        [string] $SurfaceId,

        [Parameter(ParameterSetName = 'Window', ValueFromPipelineByPropertyName)]
        [string] $WindowId,

        [Parameter(ParameterSetName = 'Direction', Mandatory)]
        [ValidateSet('left', 'right', 'up', 'down')]
        [string] $Direction
    )
    process {
        $argv = switch ($PSCmdlet.ParameterSetName) {
            'Direction' { @('focus-direction', $Direction) }
            'Surface'   { @('focus-surface', $SurfaceId) }
            'Window'    { @('focus-window', $WindowId) }
            default     { @('focus-pane', $PaneId) }
        }
        if ($PSCmdlet.ShouldProcess($argv[1], 'focus')) {
            Invoke-CmuxCli -Arguments $argv
        }
    }
}

function Close-CmuxPane {
    <# .SYNOPSIS Close a pane. sdef: close #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Position = 0, ValueFromPipelineByPropertyName)]
        [Alias('id')]
        [string] $PaneId
    )
    process {
        $argv = @('close-pane')
        if ($PaneId) { $argv += $PaneId }
        $target = if ($PaneId) { $PaneId } else { 'focused pane' }
        if ($PSCmdlet.ShouldProcess($target, 'close')) {
            Invoke-CmuxCli -Arguments $argv -NoOutput
        }
    }
}

function Close-CmuxSurface {
    <# .SYNOPSIS Close a surface (tab). sdef: close #>
    [CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
    param(
        [Parameter(Position = 0, ValueFromPipelineByPropertyName)]
        [Alias('id')]
        [string] $SurfaceId
    )
    process {
        $argv = @('close-surface')
        if ($SurfaceId) { $argv += $SurfaceId }
        $target = if ($SurfaceId) { $SurfaceId } else { 'focused surface' }
        if ($PSCmdlet.ShouldProcess($target, 'close')) {
            Invoke-CmuxCli -Arguments $argv -NoOutput
        }
    }
}

function Resize-CmuxPane {
    <# .SYNOPSIS Resize a pane by a fraction. sdef: (geometry) #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)]
        [ValidateRange(-1.0, 1.0)]
        [double] $Delta,

        [Parameter(ValueFromPipelineByPropertyName)]
        [Alias('id')]
        [string] $PaneId
    )
    process {
        $argv = @('resize-pane', $Delta.ToString([cultureinfo]::InvariantCulture))
        if ($PaneId) { $argv += @('--pane', $PaneId) }
        $target = if ($PaneId) { $PaneId } else { 'focused pane' }
        if ($PSCmdlet.ShouldProcess($target, "resize $Delta")) {
            Invoke-CmuxCli -Arguments $argv -NoOutput
        }
    }
}

function Switch-CmuxPane {
    <# .SYNOPSIS Swap two panes' positions. sdef: (geometry) #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)] [string] $First,
        [Parameter(Mandatory, Position = 1)] [string] $Second
    )
    if ($PSCmdlet.ShouldProcess("$First <-> $Second", 'swap')) {
        Invoke-CmuxCli -Arguments @('swap-pane', $First, $Second) -NoOutput
    }
}

function Rename-CmuxWorkspace {
    <# .SYNOPSIS Rename a workspace. sdef: set name of tab #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)] [string] $Name,
        [Parameter(ValueFromPipelineByPropertyName)] [string] $WorkspaceId
    )
    process {
        $argv = @('rename-workspace', $Name)
        if ($WorkspaceId) { $argv += @('--workspace', $WorkspaceId) }
        if ($PSCmdlet.ShouldProcess($Name, 'rename')) {
            Invoke-CmuxCli -Arguments $argv -NoOutput
        }
    }
}

function Select-CmuxWorkspace {
    <# .SYNOPSIS Select a workspace. sdef: (navigation) #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipelineByPropertyName)]
        [Alias('id')]
        [string] $WorkspaceId
    )
    process {
        if ($PSCmdlet.ShouldProcess($WorkspaceId, 'select')) {
            Invoke-CmuxCli -Arguments @('select-workspace', $WorkspaceId) -NoOutput
        }
    }
}

function Send-CmuxText {
    <#
    .SYNOPSIS
    Type text into a surface. sdef: input text

    .DESCRIPTION
    Goes through `cmux rpc surface.send_text`, because the typed CLI does not expose a send verb.
    Note the parameter is `surface_id`: the socket rejects camelCase for the seven routing
    selectors, and an ignored selector would silently retarget the call at the focused surface.

    .EXAMPLE
    Send-CmuxText -Text "cargo test`n"
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0, ValueFromPipeline)]
        [string] $Text,

        [Parameter(ValueFromPipelineByPropertyName)]
        [string] $SurfaceId
    )
    process {
        $params = @{ text = $Text }
        if ($SurfaceId) { $params['surface_id'] = $SurfaceId }
        $json = $params | ConvertTo-Json -Compress -Depth 8
        $target = if ($SurfaceId) { $SurfaceId } else { 'focused surface' }
        if ($PSCmdlet.ShouldProcess($target, 'send text')) {
            Invoke-CmuxCli -Arguments @('rpc', 'surface.send_text', $json)
        }
    }
}

function Invoke-CmuxRpc {
    <#
    .SYNOPSIS
    Call any socket method. sdef: perform action

    .DESCRIPTION
    The escape hatch. The typed cmdlets cover the sdef verb set; this reaches the rest of the
    advertised surface without waiting for a wrapper per method.

    .EXAMPLE
    Invoke-CmuxRpc -Method system.capabilities
    .EXAMPLE
    Invoke-CmuxRpc -Method surface.split -Parameters @{ pane_id = 'pane:1'; direction = 'right' }
    #>
    [CmdletBinding(SupportsShouldProcess)]
    param(
        [Parameter(Mandatory, Position = 0)] [string] $Method,
        [Parameter(Position = 1)] [hashtable] $Parameters = @{}
    )
    $json = $Parameters | ConvertTo-Json -Compress -Depth 16
    if ($PSCmdlet.ShouldProcess($Method, 'invoke')) {
        Invoke-CmuxCli -Arguments @('rpc', $Method, $json)
    }
}

Export-ModuleMember -Function @(
    'Test-CmuxConnection'
    'Get-CmuxCapability'
    'Get-CmuxWindow'
    'Get-CmuxPane'
    'Get-CmuxSurface'
    'Get-CmuxWorkspace'
    'New-CmuxWorkspace'
    'New-CmuxSplit'
    'New-CmuxPane'
    'Set-CmuxFocus'
    'Close-CmuxPane'
    'Close-CmuxSurface'
    'Resize-CmuxPane'
    'Switch-CmuxPane'
    'Rename-CmuxWorkspace'
    'Select-CmuxWorkspace'
    'Send-CmuxText'
    'Invoke-CmuxRpc'
)
