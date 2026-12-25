$ErrorActionPreference = 'Stop'
try {
    $request = (New-Object IO.StreamReader([Console]::OpenStandardInput())).ReadToEnd().Split("`n")
    $action = $request[0]
    $target = $request[1]
    Add-Type -Namespace Crewdeck -Name Native -MemberDefinition @'
[StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
public struct Credential {
    public int Flags;
    public int Type;
    public string TargetName;
    public string Comment;
    public long LastWritten;
    public int BlobSize;
    public IntPtr Blob;
    public int Persist;
    public int AttributeCount;
    public IntPtr Attributes;
    public string TargetAlias;
    public string UserName;
}
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredWriteW(ref Credential credential, int flags);
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredReadW(string target, int type, int flags, out IntPtr credential);
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredDeleteW(string target, int type, int flags);
'@
    $marshal = [Runtime.InteropServices.Marshal]
    $generic = 1
    $thisComputer = 2
    $done = $false
    if ($action -eq 'save') {
        $bytes = [Convert]::FromBase64String($request[2])
        $credential = New-Object Crewdeck.Native+Credential
        $credential.Type = $generic
        $credential.Persist = $thisComputer
        $credential.TargetName = $target
        $credential.UserName = 'crewdeck'
        $credential.BlobSize = $bytes.Length
        $credential.Blob = $marshal::AllocHGlobal($bytes.Length)
        $marshal::Copy($bytes, 0, $credential.Blob, $bytes.Length)
        $done = [Crewdeck.Native]::CredWriteW([ref]$credential, 0)
    } elseif ($action -eq 'read') {
        $found = [IntPtr]::Zero
        $done = [Crewdeck.Native]::CredReadW($target, $generic, 0, [ref]$found)
        if ($done) {
            $credential = $marshal::PtrToStructure($found, [type][Crewdeck.Native+Credential])
            $bytes = New-Object byte[] $credential.BlobSize
            $marshal::Copy($credential.Blob, $bytes, 0, $bytes.Length)
            [Console]::Out.Write([Convert]::ToBase64String($bytes))
        }
    } elseif ($action -eq 'delete') {
        $done = [Crewdeck.Native]::CredDeleteW($target, $generic, 0)
    }
    if ($done) { exit 0 }
    $code = $marshal::GetLastWin32Error()
    if ($code -eq 1168) { exit 44 }
    [Console]::Out.Write($code)
    exit 43
} catch {
    exit 42
}
