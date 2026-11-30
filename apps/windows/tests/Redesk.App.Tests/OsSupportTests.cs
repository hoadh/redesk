using System.Xml.Linq;
using Xunit;

namespace Redesk.App.Tests;

public class OsSupportTests
{
    [Theory]
    [InlineData(10, 0, 19045, false)] // Windows 10 22H2
    [InlineData(10, 0, 21999, false)]
    [InlineData(10, 0, 22000, true)]  // Windows 11 21H2
    [InlineData(10, 0, 26100, true)]  // Windows 11 24H2
    public void Accepts_only_windows_11(int major, int minor, int build, bool expected) =>
        Assert.Equal(expected, OsSupport.IsSupported(new Version(major, minor, build)));

    [Fact]
    public void Manifest_declares_per_monitor_v2_and_single_supported_os()
    {
        var doc = XDocument.Load(Path.Combine(AppContext.BaseDirectory, "Shared", "app.manifest"));
        var all = doc.Descendants().ToList();
        Assert.Contains(all, e => e.Name.LocalName == "dpiAwareness" && e.Value == "PerMonitorV2");
        var os = all.Where(e => e.Name.LocalName == "supportedOS").Select(e => (string?)e.Attribute("Id")).ToList();
        Assert.Equal(["{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"], os);
    }
}
