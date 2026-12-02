using Microsoft.UI.Xaml.Controls;
using Redesk.App.Services;
using Redesk.Core.Interop;
using Windows.System;

namespace Redesk.App.Views;

/// <summary>
/// Fail-safe dialog for a missing or modified native core (see <see cref="NativeLibraryGuard"/>).
/// No FFI call and no network call happens: the download page opens in the default browser only
/// when the user clicks the button, and the dialog stays open afterwards (the only other choice is Exit).
/// </summary>
public sealed partial class InstallCorruptedDialog : ContentDialog
{
    /// <summary>Official releases page; the only URL this dialog can open.</summary>
    public const string DownloadUrl = "https://github.com/hoadh/redesk/releases";

    public InstallCorruptedDialog(NativeLibraryStatus status)
    {
        InitializeComponent();
        Summary.Text = Describe(status);
        Link.Text = DownloadUrl;
        PrimaryButtonClick += OnOpenDownloadPage;
    }

    public static string Describe(NativeLibraryStatus status) => status switch
    {
        NativeLibraryStatus.Missing => $"A required file ({NativeLibraryGuard.DllName}) is missing from the redesk folder.",
        NativeLibraryStatus.HashMismatch => $"A required file ({NativeLibraryGuard.DllName}) does not match this version of redesk. It may be damaged or replaced.",
        _ => "The redesk installation could not be verified.",
    };

    private static async void OnOpenDownloadPage(ContentDialog sender, ContentDialogButtonClickEventArgs args)
    {
        args.Cancel = true; // keep the dialog: the user still has to choose Exit
        try
        {
            await Launcher.LaunchUriAsync(new Uri(DownloadUrl));
        }
#pragma warning disable CA1031 // No browser available: the URL stays visible and selectable in the dialog.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            CoreHost.Log($"open download page failed: {ex.GetType().Name}");
        }
    }
}
