@{
    RootModule        = 'Cmux.psm1'
    ModuleVersion     = '0.0.1'
    GUID              = 'b3f1a0c2-7d64-4f1e-9a3b-6c5d8e2f4a19'
    Author            = 'cmux-win'
    Description       = 'Script cmux from PowerShell. The Windows replacement for the macOS AppleScript suite (ADR 0004).'
    PowerShellVersion = '5.1'
    FunctionsToExport = @(
        'Test-CmuxConnection', 'Get-CmuxCapability', 'Get-CmuxWindow', 'Get-CmuxPane',
        'Get-CmuxSurface', 'Get-CmuxWorkspace', 'New-CmuxWorkspace', 'New-CmuxSplit',
        'New-CmuxPane', 'Set-CmuxFocus', 'Close-CmuxPane', 'Close-CmuxSurface',
        'Resize-CmuxPane', 'Switch-CmuxPane', 'Rename-CmuxWorkspace', 'Select-CmuxWorkspace',
        'Send-CmuxText', 'Invoke-CmuxRpc'
    )
    CmdletsToExport   = @()
    VariablesToExport = @()
    AliasesToExport   = @()
    PrivateData       = @{ PSData = @{ Tags = @('cmux', 'terminal', 'automation') } }
}
