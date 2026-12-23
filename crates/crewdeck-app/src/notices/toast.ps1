$ErrorActionPreference = 'Stop'
try {
    $utf8 = New-Object Text.UTF8Encoding($false)
    $text = (New-Object IO.StreamReader([Console]::OpenStandardInput(), $utf8)).ReadToEnd()
    $null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
    $null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom, ContentType = WindowsRuntime]
    $sender = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
    try {
        $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($sender)
    } catch {
        if ($_.Exception.GetBaseException().HResult -eq 0x803E0105) { exit 40 }
        exit 42
    }
    $setting = 0
    try { $setting = [int]$notifier.Setting } catch { $setting = 0 }
    if ($setting -ne 0) { exit 41 }
    if ($text.Length -eq 0) { exit 0 }
    $xml = New-Object Windows.Data.Xml.Dom.XmlDocument
    $xml.LoadXml($text)
    $notifier.Show((New-Object Windows.UI.Notifications.ToastNotification($xml)))
    exit 0
} catch {
    exit 42
}
