# Who gets into the named pipe called $Name, for the test in src/ask/pipe.rs. It looks from
# outside, at the pipe that is open: this file reads what is on it, and tries.
#
# "Another" is this user without being it: the same groups, and neither the user nor what it
# owns things as. That is as near as it gets without an account made for the test.
param([Parameter(Mandatory = $true)][string]$Name)

$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Threading;

public static class Pipe
{
    [StructLayout(LayoutKind.Sequential)]
    struct SidAndAttributes { public IntPtr Sid; public uint Attributes; }

    [StructLayout(LayoutKind.Sequential)]
    struct SecurityAttributes { public int Length; public IntPtr Descriptor; public int Inherits; }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr security,
        uint how, uint flags, IntPtr template);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr CreateNamedPipeW(string name, uint open, uint mode, uint instances,
        uint output, uint input, uint timeout, ref SecurityAttributes security);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CloseHandle(IntPtr handle);
    [DllImport("advapi32.dll")]
    static extern uint GetSecurityInfo(IntPtr handle, int kind, uint what, IntPtr owner,
        IntPtr group, IntPtr dacl, IntPtr sacl, out IntPtr descriptor);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool ConvertSecurityDescriptorToStringSecurityDescriptorW(IntPtr descriptor,
        uint revision, uint what, out IntPtr text, IntPtr length);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool ConvertStringSecurityDescriptorToSecurityDescriptorW(string text,
        uint revision, out IntPtr descriptor, IntPtr length);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool CreateRestrictedToken(IntPtr token, uint flags, uint disabled,
        SidAndAttributes[] disable, uint deleted, IntPtr delete, uint restricted,
        IntPtr restrict, out IntPtr made);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool ImpersonateLoggedOnUser(IntPtr token);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool RevertToSelf();
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();

    const uint Read = 0x80000000, Write = 0x40000000, ReadControl = 0x00020000;
    const uint MaximumAllowed = 0x02000000;
    static readonly IntPtr Invalid = new IntPtr(-1);

    static void Check(bool worked)
    {
        if (!worked) throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    // Gives back the error, or 0.
    static int Open(string name, uint access, out IntPtr pipe)
    {
        for (int tries = 0; ; tries++)
        {
            pipe = CreateFileW(name, access, 0, IntPtr.Zero, 3, 0, IntPtr.Zero);
            int error = pipe == Invalid ? Marshal.GetLastWin32Error() : 0;
            // The one before is still being let in.
            const int busy = 231;
            if (error != busy || tries == 200) return error;
            Thread.Sleep(20);
        }
    }

    // The error of trying to open it, or 0.
    public static int Open(string name)
    {
        IntPtr pipe;
        int error = Open(name, Read | Write, out pipe);
        if (error == 0) CloseHandle(pipe);
        return error;
    }

    static IntPtr Pin(SecurityIdentifier sid)
    {
        byte[] bytes = new byte[sid.BinaryLength];
        sid.GetBinaryForm(bytes, 0);
        IntPtr there = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, there, bytes.Length);
        return there;
    }

    public static int OpenAsAnother(string name)
    {
        WindowsIdentity me = WindowsIdentity.GetCurrent();
        SidAndAttributes[] disable = new SidAndAttributes[3];
        disable[0].Sid = Pin(me.User);
        disable[1].Sid = Pin(me.Owner);
        disable[2].Sid = Pin(new SecurityIdentifier("S-1-5-32-544"));
        IntPtr token, another;
        Check(OpenProcessToken(GetCurrentProcess(), MaximumAllowed, out token));
        Check(CreateRestrictedToken(token, 0, 3, disable, 0, IntPtr.Zero, 0, IntPtr.Zero,
            out another));
        Check(ImpersonateLoggedOnUser(another));
        try { return Open(name); }
        finally { RevertToSelf(); }
    }

    // One that everybody may open, to show that another can be let in.
    public static void MakeForAll(string name)
    {
        SecurityAttributes security = new SecurityAttributes();
        security.Length = Marshal.SizeOf(typeof(SecurityAttributes));
        Check(ConvertStringSecurityDescriptorToSecurityDescriptorW("D:(A;;GA;;;WD)", 1,
            out security.Descriptor, IntPtr.Zero));
        IntPtr pipe = CreateNamedPipeW(name, 3, 0, 1, 512, 512, 0, ref security);
        Check(pipe != Invalid);
    }

    // The owner, who may do what, and the label, in the words of Windows.
    public static string Rights(string name)
    {
        IntPtr pipe;
        int refused = Open(name, Read | Write | ReadControl, out pipe);
        if (refused != 0) throw new Win32Exception(refused);
        const uint what = 0x1 | 0x4 | 0x10;
        IntPtr descriptor, text;
        uint error = GetSecurityInfo(pipe, 6, what, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero,
            IntPtr.Zero, out descriptor);
        if (error != 0) throw new Win32Exception((int)error);
        Check(ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, 1, what,
            out text, IntPtr.Zero));
        return Marshal.PtrToStringUni(text);
    }
}
'@

$pipe = '\\.\pipe\' + $Name
$rights = [Pipe]::Rights($pipe)
$owner = (New-Object System.Security.AccessControl.RawSecurityDescriptor $rights).Owner
"rights $($rights.Substring($rights.IndexOf('D:')))"
"owned by who it runs as: $($owner -eq [System.Security.Principal.WindowsIdentity]::GetCurrent().Owner)"
"this user: $([Pipe]::Open($pipe))"
"another: $([Pipe]::OpenAsAnother($pipe))"
[Pipe]::MakeForAll($pipe + '-all')
"another, where all may: $([Pipe]::OpenAsAnother($pipe + '-all'))"
