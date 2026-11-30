namespace Redesk.App;

/// <summary>Windows 11 only (build 22000+). Windows 10 shares the manifest GUID, so check at runtime.</summary>
public static class OsSupport
{
    public const int MinimumBuild = 22000;

    public static bool IsSupported(Version osVersion)
    {
        ArgumentNullException.ThrowIfNull(osVersion);
        return osVersion.Major > 10 || (osVersion.Major == 10 && osVersion.Build >= MinimumBuild);
    }
}
