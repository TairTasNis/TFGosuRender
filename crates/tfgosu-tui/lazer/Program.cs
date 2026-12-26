using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.Loader;
using System.Text.Json;
using Realms;

// The caller supplies a disposable snapshot. Never open the live game database.
var client = args[0];
AssemblyLoadContext.Default.Resolving += (_, name) =>
    name.Name is "Realm" or "MongoDB.Bson" or "Remotion.Linq"
        ? Assembly.LoadFrom(Path.Combine(client, name.Name + ".dll")) : null;

ReadIndex(args[1], int.Parse(args[2]), args[3]);

[MethodImpl(MethodImplOptions.NoInlining)]
static void ReadIndex(string snapshot, int wanted, string query)
{
    using var db = Realm.GetInstance(new RealmConfiguration(snapshot) {
        IsDynamic = true, IsReadOnly = true
    });
    var words = query.Split(new[]{' ', '-', '_'}, StringSplitOptions.RemoveEmptyEntries);
    foreach (var set in db.DynamicApi.All("BeatmapSet"))
    {
        var entry = set.DynamicApi;
        if (entry.Get<bool>("DeletePending")) continue;
        Dictionary<string,string>? files = null;
        foreach (var beatmap in entry.GetList<IRealmObjectBase>("Beatmaps"))
        {
            var map = beatmap.DynamicApi;
            if (wanted > 0 && map.Get<int>("OnlineID") != wanted) continue;
            var meta = map.Get<IRealmObjectBase>("Metadata").DynamicApi;
            if (wanted == 0)
            {
                var text = string.Join(" ", meta.Get<string>("Title"), meta.Get<string>("TitleUnicode"),
                                       meta.Get<string>("Artist"), meta.Get<string>("ArtistUnicode"));
                if (!words.All(w => text.Contains(w, StringComparison.OrdinalIgnoreCase))) continue;
            }
            if (files == null)
            {
                files = new(StringComparer.OrdinalIgnoreCase);
                foreach (var file in entry.GetList<IRealmObjectBase>("Files"))
                    files[file.DynamicApi.Get<string>("Filename")] =
                        file.DynamicApi.Get<IRealmObjectBase>("File").DynamicApi.Get<string>("Hash");
            }
            string? Lookup(string field) => files.GetValueOrDefault(meta.Get<string>(field) ?? "");
            var audio = Lookup("AudioFile");
            if (audio == null) continue;
            Console.WriteLine(JsonSerializer.Serialize(new {
                map = map.Get<string>("Hash"), audio, background = Lookup("BackgroundFile")
            }));
            if (wanted > 0) return;
        }
    }
}
