using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Redesk.App.Services;

namespace Redesk.App;

/// <summary>Main window shell. Connection list and tabs arrive in phase 10.</summary>
public sealed partial class MainWindow : Window
{
    public MainWindow()
    {
        InitializeComponent();
        ExtendsContentIntoTitleBar = true;
    }

    /// <summary>Broken install: message only, no FFI calls.</summary>
    public void ShowFatal(string message)
    {
        Root.Children.Clear();
        Root.Children.Add(new InfoBar
        {
            Severity = InfoBarSeverity.Error,
            IsOpen = true,
            IsClosable = false,
            Title = "redesk cannot start",
            Message = message,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(24),
        });
    }

    public void ShowStart(LaunchOptions options)
    {
        ArgumentNullException.ThrowIfNull(options);
        Title = options.Diagnostics ? "redesk (diagnostics)" : "redesk";
#if REDESK_DIAGNOSTICS
        if (options.Diagnostics)
        {
            var page = new Views.DiagnosticsPage { HostWindow = AppWindow };
            Root.Children.Clear();
            Root.Children.Add(page);
            if (options.IsSelfTest)
            {
                page.Loaded += async (_, _) => await page.RunSelfTestAsync(options);
            }
        }
#endif
    }
}
