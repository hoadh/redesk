using Microsoft.UI.Xaml.Controls;
using WinRT;

namespace Redesk.App.Interop;

/// <summary>Hands a SwapChainPanel to the Rust presenter as a raw COM pointer.</summary>
internal static class SwapChainPanelInterop
{
    /// <summary>
    /// Returns the panel's raw <c>IInspectable*</c> (no AddRef). Rust validates it with
    /// QueryInterface(ISwapChainPanelNative) and takes its own reference; the caller keeps the
    /// panel alive until the presenter is detached. UI thread only.
    /// </summary>
    public static ulong GetPanelPointer(SwapChainPanel panel)
    {
        ArgumentNullException.ThrowIfNull(panel);
        return (ulong)((IWinRTObject)panel).NativeObject.ThisPtr;
    }
}
