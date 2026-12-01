using Redesk.Core.Ffi;
using Xunit;

namespace Redesk.Ffi.Tests;

/// <summary>Profile, group and settings APIs through the real native library and a temp directory.</summary>
public class ProfileApiTests
{
    [Fact]
    public async Task Crud_round_trips_through_ffi_and_raises_change_events()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir);
        var profiles = rig.Core.Profiles();

        var draft = profiles.NewProfile("Office", FfiProtocol.Rdp, "10.0.0.5") with { Username = "alice", Tags = ["work", "lab"] };
        Assert.Equal((ushort)3389, draft.Port);
        Assert.NotNull(draft.Rdp);

        var saved = await profiles.Save(draft);
        await rig.WaitFor(e => e is FfiEvent.ProfilesChanged { Kind: FfiProfileChangeKind.Saved } c && c.ProfileId == saved.Id ? c : null);
        Assert.Equal("Office", saved.Name);
        Assert.True(saved.Created > 0 && saved.Modified >= saved.Created);
        Assert.True(File.Exists(Path.Combine(dir.Roaming, "profiles", saved.Id + ".toml")));

        var loaded = await profiles.Get(saved.Id);
        Assert.Equal(saved with { Tags = [] }, loaded! with { Tags = [] });
        Assert.Equal(saved.Tags, loaded.Tags);
        Assert.Null(await profiles.Get(Guid.NewGuid().ToString()));

        var edited = await profiles.Save(saved with { Name = "Office 2", Rdp = saved.Rdp! with { ColorDepth = 16 } });
        Assert.Equal((byte)16, edited.Rdp!.ColorDepth);

        var copy = await profiles.Duplicate(saved.Id);
        Assert.Equal("Office 2 (copy)", copy.Name);
        Assert.NotEqual(saved.Id, copy.Id);

        var all = await profiles.List();
        Assert.Equal(2, all.Length);
        var hits = await profiles.Search(new FfiProfileQuery("lab", new FfiGroupFilter.Any(), FfiProtocol.Rdp, null));
        Assert.Equal(2, hits.Length);
        Assert.Empty(await profiles.Search(new FfiProfileQuery("nothing-like-this", new FfiGroupFilter.Any(), null, null)));

        await profiles.Delete(copy.Id);
        await rig.WaitFor(e => e is FfiEvent.ProfilesChanged { Kind: FfiProfileChangeKind.Deleted } c && c.ProfileId == copy.Id ? c : null);
        Assert.Single(await profiles.List());
        Assert.False(File.Exists(Path.Combine(dir.Roaming, "profiles", copy.Id + ".toml")));
    }

    [Fact]
    public async Task Validation_and_argument_errors_map_to_core_exceptions()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir);
        var profiles = rig.Core.Profiles();
        var draft = profiles.NewProfile("Office", FfiProtocol.Vnc, "host");

        var noHost = await Assert.ThrowsAsync<CoreException.InvalidInput>(() => profiles.Save(draft with { Host = "" }));
        Assert.Equal("host", noHost.field);
        Assert.Equal("error.invalid_input", noHost.messageKey);

        var badPort = await Assert.ThrowsAsync<CoreException.InvalidInput>(() => profiles.Save(draft with { Port = 0 }));
        Assert.Equal("port", badPort.field);

        var badId = await Assert.ThrowsAsync<CoreException.InvalidInput>(() => profiles.Get("not-a-uuid"));
        Assert.Equal("id", badId.field);
        await Assert.ThrowsAsync<CoreException.InvalidInput>(() => profiles.Save(draft with { Group = "nope" }));

        var missing = await Assert.ThrowsAsync<CoreException.NotFound>(() => profiles.Delete(Guid.NewGuid().ToString()));
        Assert.Equal("error.not_found", missing.messageKey);

        Assert.Empty(await profiles.List());
    }

    [Fact]
    public async Task Unknown_fields_written_by_a_newer_build_survive_an_edit_through_ffi()
    {
        using var dir = new TempDir();
        string id;
        await using (var first = await CoreTestRig.StartAsync(dir))
        {
            id = await first.AddProfileAsync("future.example.com");
        }

        // A newer build wrote two keys we do not know: one at the top level, one inside [rdp].
        var file = Path.Combine(dir.Roaming, "profiles", id + ".toml");
        var text = File.ReadAllText(file).ReplaceLineEndings("\n");
        Assert.Contains("[rdp]", text, StringComparison.Ordinal);
        File.WriteAllText(file, "future_top = 42\n" + text + "future_rdp = true\n");

        await using var rig = await CoreTestRig.StartAsync(dir);
        var profiles = rig.Core.Profiles();
        var loaded = await profiles.Get(id);
        Assert.NotNull(loaded);
        await profiles.Save(loaded with { Name = "renamed by older build" });

        var after = File.ReadAllText(file);
        Assert.Contains("renamed by older build", after, StringComparison.Ordinal);
        Assert.Contains("future_top = 42", after, StringComparison.Ordinal);
        Assert.Contains("future_rdp = true", after, StringComparison.Ordinal);
    }

    [Fact]
    public async Task Groups_can_be_created_assigned_and_deleted()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir);
        var profiles = rig.Core.Profiles();

        var group = await profiles.CreateGroup("Lab", null);
        var id = await rig.AddProfileAsync("grouped.example.com");
        await profiles.Save((await profiles.Get(id))! with { Group = group.Id });
        Assert.Single(await profiles.Search(new FfiProfileQuery(null, new FfiGroupFilter.Group(group.Id), null, null)));

        await profiles.RenameGroup(group.Id, "Lab 2");
        Assert.Equal("Lab 2", Assert.Single(await profiles.ListGroups()).Name);

        await profiles.DeleteGroup(group.Id);
        Assert.Empty(await profiles.ListGroups());
        Assert.Null((await profiles.Get(id))!.Group);
    }

    [Fact]
    public async Task Descriptors_exist_for_every_protocol()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir);
        foreach (var protocol in Enum.GetValues<FfiProtocol>())
        {
            var descriptors = rig.Core.Profiles().Descriptors(protocol);
            Assert.NotEmpty(descriptors);
            Assert.All(descriptors, d => Assert.Equal(protocol, d.Protocol));
        }
    }

    [Fact]
    public async Task Settings_update_keeps_unknown_keys_and_window_placement_round_trips()
    {
        using var dir = new TempDir();
        Directory.CreateDirectory(dir.Roaming);
        File.WriteAllText(Path.Combine(dir.Roaming, "settings.toml"), "theme = \"dark\"\nfuture_flag = true\n");

        await using var rig = await CoreTestRig.StartAsync(dir);
        var settings = rig.Core.Settings();
        var current = await settings.Get();
        Assert.Equal(FfiTheme.Dark, current.Theme);
        Assert.False(current.UpdateCheckEnabled);
        Assert.False(current.MinidumpOptIn);

        var updated = await settings.Update(current with { DefaultProtocol = FfiProtocol.Ssh });
        Assert.Equal(FfiProtocol.Ssh, updated.DefaultProtocol);
        var text = File.ReadAllText(Path.Combine(dir.Roaming, "settings.toml"));
        Assert.Contains("future_flag = true", text, StringComparison.Ordinal);
        Assert.Contains("default_protocol = \"ssh\"", text, StringComparison.Ordinal);

        Assert.Null(await settings.WindowPlacement());
        await settings.SetWindowPlacement("x=1;y=2");
        Assert.Equal("x=1;y=2", await settings.WindowPlacement());
        await Assert.ThrowsAsync<CoreException.InvalidInput>(() => settings.SetWindowPlacement(new string('a', 5000)));
    }

    [Fact]
    public async Task Trust_api_reports_nothing_for_an_unknown_host_and_validates_the_endpoint()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir);
        var trust = rig.Core.Trust();
        var endpoint = new FfiTrustEndpoint(FfiProtocol.Rdp, "never-seen.example.com", 3389);

        Assert.Null(await trust.Lookup(endpoint));
        Assert.False(await trust.Forget(endpoint));
        await Assert.ThrowsAsync<CoreException.InvalidInput>(() => trust.Lookup(endpoint with { Port = 0 }));
    }
}
