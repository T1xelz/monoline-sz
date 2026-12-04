param(
    [ValidateSet('Archive', 'Folder', 'OpenClass')]
    [string]$Mode = 'Archive',
    [string]$InitialPath
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()

$initial = [System.IO.Path]::GetFullPath($InitialPath)
$directory = if (Test-Path -LiteralPath $initial -PathType Container) {
    $initial
} else {
    [System.IO.Path]::GetDirectoryName($initial)
}
while ($directory -and -not (Test-Path -LiteralPath $directory -PathType Container)) {
    $directory = [System.IO.Path]::GetDirectoryName($directory)
}

$owner = [System.Windows.Forms.Form]::new()
$owner.TopMost = $true
$owner.ShowInTaskbar = $false
$dialog = $null
try {
    if ($Mode -eq 'Folder') {
        $dialog = [System.Windows.Forms.FolderBrowserDialog]::new()
        $dialog.Description = 'Choose a folder for .class files'
        $dialog.SelectedPath = $directory
    } elseif ($Mode -eq 'OpenClass') {
        $dialog = [System.Windows.Forms.OpenFileDialog]::new()
        $dialog.Title = 'Open edited Java class'
        $dialog.Filter = 'Java class (*.class)|*.class'
        $dialog.CheckFileExists = $true
        $dialog.Multiselect = $false
        $dialog.InitialDirectory = $directory
    } else {
        $dialog = [System.Windows.Forms.SaveFileDialog]::new()
        $dialog.Title = 'Save classes as JAR'
        $dialog.Filter = 'Java archive (*.jar)|*.jar'
        $dialog.DefaultExt = 'jar'
        $dialog.AddExtension = $true
        $dialog.OverwritePrompt = $true
        $dialog.InitialDirectory = $directory
        $dialog.FileName = if ([System.IO.Path]::GetExtension($initial) -eq '.jar') {
            [System.IO.Path]::GetFileName($initial)
        } else {
            'classes.jar'
        }
    }
    if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
        $selected = if ($Mode -eq 'Folder') { $dialog.SelectedPath } else { $dialog.FileName }
        if ($Mode -eq 'Archive' -and [System.IO.Path]::GetExtension($selected) -ne '.jar') {
            throw 'Choose a filename ending in .jar.'
        }
        if ($Mode -eq 'OpenClass' -and [System.IO.Path]::GetExtension($selected) -ne '.class') {
            throw 'Choose a filename ending in .class.'
        }
        if ($Mode -eq 'Folder' -and [System.IO.Path]::GetExtension($selected) -eq '.jar') {
            throw 'Choose a folder whose name does not end in .jar.'
        }
        ConvertTo-Json -InputObject $selected -Compress
    } else {
        'null'
    }
} finally {
    if ($dialog) {
        $dialog.Dispose()
    }
    $owner.Dispose()
}
