using System.Runtime.InteropServices;

namespace Redesk.App.Interop;

/// <summary>
/// Hides the local mouse cursor while it is over a session picture: the presenter draws the remote
/// cursor itself (software overlay, ADR 0003), so a second, local one would show next to it.
/// <para>
/// WinUI 3 offers no way to make <c>ProtectedCursor</c> invisible: <c>InputSystemCursor</c> has no
/// blank shape and there is no public factory from an HCURSOR. The Win32 display counter
/// (<c>ShowCursor</c>) does hide it for this thread's windows; every <see cref="Hide"/> is paired
/// with a <see cref="Show"/> by the owner, one flag per instance keeps the counter balanced.
/// UI thread only.
/// </para>
/// </summary>
internal sealed class LocalCursor
{
    private bool _hidden;

    public bool IsHidden => _hidden;

    public void Hide()
    {
        if (!_hidden)
        {
            _hidden = true;
            _ = ShowCursor(0);
        }
    }

    public void Show()
    {
        if (_hidden)
        {
            _hidden = false;
            _ = ShowCursor(1);
        }
    }

#pragma warning disable SYSLIB1054 // BOOL as int keeps the signature blittable; no marshalling stub (and no unsafe) needed.
    [DllImport("user32.dll", ExactSpelling = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern int ShowCursor(int show);
#pragma warning restore SYSLIB1054
}
