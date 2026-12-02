using Microsoft.UI.Xaml;
using Redesk.App.Services;

namespace Redesk.App;

/// <summary>Application entry. Verifies the native core before any FFI call.</summary>
public partial class App : Application
{
    private MainWindow? _window;

    public App()
    {
        InitializeComponent();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        if (!OsSupport.IsSupported(Environment.OSVersion.Version))
        {
            Exit();
            return;
        }

        var options = LaunchOptions.Parse(Environment.GetCommandLineArgs().Skip(1));
        _window = new MainWindow();
        _window.Activate();
        if (!CoreHost.Initialize(_window.DispatcherQueue))
        {
            // Fail-safe: no FFI call; the dialog offers the download page or Exit.
            _ = RunAsync(_window.ShowInstallCorruptedAsync(CoreHost.NativeStatus));
            return;
        }

        _ = RunAsync(_window.StartAsync(options));
    }

    /// <summary>Observes a fire-and-forget UI task so a failure is logged instead of lost.</summary>
    private static async Task RunAsync(Task task)
    {
        try
        {
            await task;
        }
#pragma warning disable CA1031 // Top-level UI task: log, never crash during startup.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            CoreHost.Log($"startup task failed: {ex}");
        }
    }
}
