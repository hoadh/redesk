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
        if (!CoreHost.Initialize(_window.DispatcherQueue))
        {
            _window.ShowFatal("redesk installation is corrupted (native core mismatch). Please reinstall redesk.");
        }
        else
        {
            _window.ShowStart(options);
        }

        _window.Activate();
    }
}
