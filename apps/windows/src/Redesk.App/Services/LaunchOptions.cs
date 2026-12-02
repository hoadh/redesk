using System.Globalization;

namespace Redesk.App.Services;

/// <summary>
/// Command-line options. <c>--diagnostics</c> opens the hidden diagnostics page.
/// G1 self-tests (diagnostics builds only) run unattended, write JSON to <c>--out</c>, then exit:
/// <c>--g1-storm=SECONDS</c> (10k events/s with the window minimized) and
/// <c>--g1-present=SECONDS</c> (full-screen 1080p test pattern on-time ratio). The phase-5 smoke test
/// <c>--p05-loopback-smoke=SECONDS</c> opens a loopback session in a tab (real presenter, real
/// input path), then writes its numbers to <c>--out</c> and exits.
/// </summary>
public sealed record LaunchOptions(bool Diagnostics, int StormSeconds, int PresentSeconds, string? OutputPath, int LoopbackSmokeSeconds = 0)
{
    /// <summary>A G1 self-test: runs on the diagnostics page, no core.</summary>
    public bool IsSelfTest => StormSeconds > 0 || PresentSeconds > 0;

    /// <summary>The loopback smoke test: needs a (test) core and a session tab.</summary>
    public bool IsLoopbackSmoke => LoopbackSmokeSeconds > 0;

    public static LaunchOptions Parse(IEnumerable<string> args)
    {
        ArgumentNullException.ThrowIfNull(args);
        bool diagnostics = false;
        int storm = 0, present = 0, smoke = 0;
        string? output = null;
        foreach (var arg in args)
        {
            if (arg == "--diagnostics")
            {
                diagnostics = true;
            }
            else if (TryValue(arg, "--g1-storm=", out var s))
            {
                storm = ParseSeconds(s);
            }
            else if (TryValue(arg, "--g1-present=", out var p))
            {
                present = ParseSeconds(p);
            }
            else if (TryValue(arg, "--p05-loopback-smoke=", out var l))
            {
                smoke = ParseSeconds(l);
            }
            else if (TryValue(arg, "--out=", out var o))
            {
                output = o;
            }
        }

        return new LaunchOptions(diagnostics || storm > 0 || present > 0 || smoke > 0, storm, present, output, smoke);
    }

    private static bool TryValue(string arg, string prefix, out string value)
    {
        value = arg.StartsWith(prefix, StringComparison.Ordinal) ? arg[prefix.Length..] : string.Empty;
        return value.Length > 0;
    }

    private static int ParseSeconds(string s) =>
        int.TryParse(s, NumberStyles.None, CultureInfo.InvariantCulture, out var v) && v is > 0 and <= 3600 ? v : 0;
}
