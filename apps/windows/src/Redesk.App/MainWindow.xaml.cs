using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Redesk.App.Controls;
using Redesk.App.Services;
using Redesk.App.ViewModels;
using Redesk.App.Views;
using Redesk.Core.Interop;

namespace Redesk.App;

/// <summary>Temporary shell: a TabView hosting sessions (and dev pages). Connection list and real tabs arrive in phase 10.</summary>
public sealed partial class MainWindow : Window
{
    private static readonly TimeSpan ShutdownTimeout = TimeSpan.FromSeconds(3);

    private bool _closing;
    private bool _closeApproved;

    /// <summary>The native window handle (keyboard grab anchor).</summary>
    internal nint WindowHandle => WinRT.Interop.WindowNative.GetWindowHandle(this);

    /// <summary>Sizes of the window and its content (smoke test diagnostics).</summary>
    internal string DescribeLayout() =>
        $"window {AppWindow.Size.Width}x{AppWindow.Size.Height} root {Root.ActualWidth:F0}x{Root.ActualHeight:F0} tabs {Tabs.ActualWidth:F0}x{Tabs.ActualHeight:F0}";

    public MainWindow()
    {
        InitializeComponent();
        AppWindow.Closing += OnAppWindowClosing;
        Activated += OnWindowActivated;
    }

    /// <summary>
    /// Alt+Tab, the Start menu or another app taking over must release the keys held on the remote
    /// side: the focused XAML element gets no <c>LostFocus</c> when only the window is deactivated.
    /// </summary>
    private void OnWindowActivated(object sender, WindowActivatedEventArgs args)
    {
        if (Tabs.SelectedItem is TabViewItem { Content: SessionView view })
        {
            view.OnWindowActivationChanged(args.WindowActivationState != WindowActivationState.Deactivated);
        }
    }

    /// <summary>
    /// Broken install (missing or modified native core): modal dialog, no FFI call. "Exit" ends the app.
    /// </summary>
    public async Task ShowInstallCorruptedAsync(NativeLibraryStatus status)
    {
        Title = "redesk";
        await WhenLoadedAsync();
        try
        {
            var dialog = new InstallCorruptedDialog(status) { XamlRoot = Root.XamlRoot };
            await dialog.ShowAsync();
        }
#pragma warning disable CA1031 // Whatever happens, a broken install must not keep running.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            CoreHost.Log($"install dialog failed: {ex.GetType().Name}");
        }

        Application.Current.Exit();
    }

    /// <summary>Starts the core and shows the shell. G1 self-tests keep their old path (no core).</summary>
    public async Task StartAsync(LaunchOptions options)
    {
        ArgumentNullException.ThrowIfNull(options);
        Title = options.Diagnostics ? "redesk (diagnostics)" : "redesk";
#if REDESK_DIAGNOSTICS
        if (options.IsSelfTest)
        {
            var testPage = new DiagnosticsPage { HostWindow = AppWindow };
            Root.Children.Clear();
            Grid.SetRowSpan(testPage, 3);
            Root.Children.Add(testPage);
            testPage.Loaded += async (_, _) => await testPage.RunSelfTestAsync(options);
            return;
        }
#endif
        await WhenLoadedAsync();
#if REDESK_DIAGNOSTICS
        if (options.IsLoopbackSmoke)
        {
            await LoopbackSmoke.RunAsync(this, options);
            return;
        }
#endif
        if (!await CoreHost.StartCoreAsync(ShowPromptAsync, WindowHandle))
        {
            StatusBar.Title = "redesk could not start its core";
            StatusBar.Message = CoreHost.StartError ?? "Unknown error. See the log for details.";
            StatusBar.IsOpen = true;
        }
        else if (CoreHost.PlatformDegraded is { } degraded)
        {
            // The core runs, but nothing can be drawn and there is no clipboard sync: say so.
            StatusBar.Severity = InfoBarSeverity.Warning;
            StatusBar.Title = "Remote desktops cannot be shown";
            StatusBar.Message = "The Windows display layer did not start, so sessions would stay black. " + degraded;
            StatusBar.IsOpen = true;
        }

        UpdateEmptyState();
#if REDESK_DIAGNOSTICS
        BuildDevBar(options);
#endif
    }

    private async Task ShowPromptAsync(PromptViewModel vm)
    {
        var dialog = new PromptDialog(vm) { XamlRoot = Root.XamlRoot };
        await dialog.ShowAsync();
    }

    // ---- tabs ----------------------------------------------------------------------------

    /// <summary>Adds a session tab and selects it.</summary>
    internal SessionView AddSessionTab(SessionViewModel vm)
    {
        ArgumentNullException.ThrowIfNull(vm);
        var view = new SessionView(vm);
        var item = new TabViewItem { Header = vm.Title, Content = view, Tag = vm };
        vm.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(SessionViewModel.ServerTitleLabeled))
            {
                ToolTipService.SetToolTip(item, vm.ServerTitleLabeled);
            }
        };
        vm.Closed += (_, _) => RemoveTab(item);
        AddTab(item);
        return view;
    }

    private void AddTab(TabViewItem item)
    {
        Tabs.TabItems.Add(item);
        Tabs.SelectedItem = item;
        UpdateEmptyState();
    }

    private void RemoveTab(TabViewItem item)
    {
        Tabs.TabItems.Remove(item);
        UpdateEmptyState();
    }

    private void UpdateEmptyState() =>
        EmptyText.Visibility = Tabs.TabItems.Count == 0 ? Visibility.Visible : Visibility.Collapsed;

    private void OnTabCloseRequested(TabView sender, TabViewTabCloseRequestedEventArgs args)
    {
        if (args.Tab.Tag is SessionViewModel vm)
        {
            vm.Close(); // detaches the view, ends the session, then removes the tab
        }
        else
        {
            RemoveTab(args.Tab);
        }
    }

    // ---- exit ----------------------------------------------------------------------------

    /// <summary>Closes sessions gracefully (bounded wait) before the window and process go away.</summary>
    private async void OnAppWindowClosing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        if (_closeApproved || CoreHost.Core is null)
        {
            return;
        }

        args.Cancel = true;
        if (_closing)
        {
            return;
        }

        _closing = true;
        try
        {
            foreach (var item in Tabs.TabItems.OfType<TabViewItem>().ToArray())
            {
                if (item.Tag is SessionViewModel vm)
                {
                    vm.Close();
                }
            }

            await CoreHost.ShutdownAsync(ShutdownTimeout);
        }
#pragma warning disable CA1031 // Exit must always complete.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            CoreHost.Log($"shutdown failed: {ex.GetType().Name}");
        }
        finally
        {
            _closeApproved = true;
            Close();
        }
    }

    private Task WhenLoadedAsync()
    {
        if (Root.IsLoaded)
        {
            return Task.CompletedTask;
        }

        var tcs = new TaskCompletionSource();
        void OnLoaded(object sender, RoutedEventArgs e)
        {
            Root.Loaded -= OnLoaded;
            tcs.TrySetResult();
        }

        Root.Loaded += OnLoaded;
        return tcs.Task;
    }

#if REDESK_DIAGNOSTICS
    // ---- development commands (diagnostics builds only) -----------------------------------

    private void BuildDevBar(LaunchOptions options)
    {
        var quick = new Button { Content = "Quick connect..." };
        quick.Click += (_, _) => OpenQuickConnectTab();
        quick.IsEnabled = CoreHost.Sessions is not null;
        var diagnostics = new Button { Content = "Diagnostics" };
        diagnostics.Click += (_, _) => OpenDiagnosticsTab();
        DevBar.Children.Add(quick);
        DevBar.Children.Add(diagnostics);
        DevBar.Visibility = Visibility.Visible;
        if (options.Diagnostics)
        {
            OpenDiagnosticsTab();
        }
    }

    private void OpenQuickConnectTab()
    {
        if (CoreHost.Core is not { } core || CoreHost.Sessions is not { } sessions)
        {
            return;
        }

        var item = new TabViewItem { Header = "Quick connect" };
        item.Content = new DevQuickConnectPage(new QuickConnectService(core.Profiles(), sessions), vm =>
        {
            RemoveTab(item);
            AddSessionTab(vm);
        });
        AddTab(item);
    }

    private void OpenDiagnosticsTab()
    {
        AddTab(new TabViewItem { Header = "Diagnostics", Content = new DiagnosticsPage { HostWindow = AppWindow } });
    }
#endif
}
