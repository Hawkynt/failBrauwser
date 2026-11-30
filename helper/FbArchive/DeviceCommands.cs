using System.Text.Json;
using Compression.Lib;
using Compression.Registry;
using F = Compression.Lib.FormatDetector.Format;

namespace FbArchive;

/// <summary>
/// The operations of <see cref="Commands"/> on an opened drive (<see cref="Device"/>): the same
/// readers and the same in-place editors as for an image file, run over the device's stream.
/// </summary>
public static class DeviceCommands {
  static DeviceCommands() => FormatRegistration.EnsureInitialized();

  /// <summary>
  /// Why the volume on <paramref name="d"/> cannot be changed, if that is the case. Every file system
  /// CompressionWorkbench has an editor for is written — the same rule as for an image file, and the
  /// same few whose edits are known to damage it stay read-only. What keeps a drive safe is not a list
  /// of formats but <see cref="Device.Change"/>: an edit that would leave the drive at another size,
  /// or a volume that does not read back with the edit in it, reaches the drive with nothing written.
  /// </summary>
  public static string? ReadOnlyReason(Device d, F format, string? force) {
    if (force != null) return Commands.ReadOnlyReason(format, d.Path) ?? "a chosen Open-as container opens read-only";
    if (!d.Writable) return "The drive was opened read-only.";
    if (Commands.NotEditable.TryGetValue(format.ToString(), out var why)) return why;
    var ops = Ops(format);
    // CompressionWorkbench keeps every file system in a FileSystem.* namespace; a partition table or a
    // disk image container (FileFormat.*) is no file system, and its "edit" would add or drop partitions.
    if (ops.GetType().Namespace?.StartsWith("FileSystem.", StringComparison.Ordinal) != true)
      return $"{format} is no file system: on a drive only a file system is written, and the partitions of a whole drive are opened on their own.";
    if (ops is not IArchiveModifiable) return $"{format} volumes cannot be changed: CompressionWorkbench reads them but has no editor for them.";
    return null;
  }

  private static F Detect(Device d, Stream s, string? force) {
    if (force != null) return Commands.ParseFormat(force);
    s.Position = 0;
    var format = FormatDetector.DetectByContent(s);
    s.Position = 0;
    return format != F.Unknown ? format : throw new NotSupportedException($"{d.Path} holds no file system failBrauwser can read.");
  }

  private static IArchiveFormatOperations Ops(F format)
    => FormatRegistry.GetArchiveOps(format.ToString()) ?? throw new NotSupportedException($"Nothing reads a {format} volume as a folder.");

  private static List<ArchiveEntry> ListOf(IArchiveFormatOperations ops, Stream s, string? password) {
    s.Position = 0;
    return ops.List(s, password)
      .Select(e => new ArchiveEntry(e.Index, e.Name, e.OriginalSize, e.CompressedSize, e.Method, e.IsDirectory, e.IsEncrypted, e.LastModified))
      .ToList();
  }

  public static void Probe(Utf8JsonWriter w, Device d) {
    using var s = d.Open();
    s.Position = 0;
    var format = FormatDetector.DetectByContent(s);
    var archive = format != F.Unknown && FormatRegistry.GetArchiveOps(format.ToString()) != null;
    w.WriteBoolean("archive", archive);
    w.WriteString("format", format.ToString());
    w.WriteBoolean("writable", archive && ReadOnlyReason(d, format, null) == null);
  }

  public static void List(Utf8JsonWriter w, Device d, string? password, string? force) {
    using var s = d.Open();
    var format = Detect(d, s, force);
    var entries = ListOf(Ops(format), s, password);
    var why = ReadOnlyReason(d, format, force);
    w.WriteString("format", format.ToString());
    w.WriteBoolean("writable", why == null);
    if (why != null) w.WriteString("readonly_reason", why);
    Commands.WriteEntries(w, entries);
  }

  /// <summary>An archive or volume found on the drive (a partition of a whole drive, an image file on a volume), read where it is.</summary>
  public static void ListNested(Utf8JsonWriter w, Device d, string? force, IReadOnlyList<Level> levels, string? password) {
    using var noTemp = NoTempFiles.Scope();
    var s = d.Open();
    F format;
    try { format = Detect(d, s, force); } catch { s.Dispose(); throw; }
    using var n = Nested.OpenOn(s, format, Path.GetFileName(d.Path), levels);
    var entries = Commands.ListOpened(n, password);
    w.WriteNumber("nested_levels", levels.Count);
    w.WriteString("format", n.Format.ToString());
    w.WriteBoolean("writable", false);
    w.WriteString("readonly_reason", n.ReadOnlyReason ?? "read-only");
    Commands.WriteEntries(w, entries);
  }

  public static void ExtractNested(Utf8JsonWriter w, Device d, string? force, IReadOnlyList<Level> levels, string dest, string[]? names, string? password) {
    Directory.CreateDirectory(dest);
    using var noTemp = NoTempFiles.Scope();
    var s = d.Open();
    F format;
    try { format = Detect(d, s, force); } catch { s.Dispose(); throw; }
    using var n = Nested.OpenOn(s, format, Path.GetFileName(d.Path), levels);
    var all = Commands.ListOpened(n, password);
    var raw = Wanted(all, names, dest);
    var ops = FormatRegistry.GetArchiveOps(n.Format.ToString()) ?? throw new NotSupportedException($"Cannot extract format: {n.Format}");
    n.Stream.Position = 0;
    ops.Extract(n.Stream, dest, password, raw);
    EmptyFolders(all, names, dest);
    w.WriteNumber("nested_levels", levels.Count);
  }

  public static void Extract(Device d, string dest, string[]? names, string? password, string? force) {
    Directory.CreateDirectory(dest);
    using var s = d.Open();
    var format = Detect(d, s, force);
    var ops = Ops(format);
    var all = ListOf(ops, s, password);
    var before = Progress.BytesBelow(dest);
    var wanted = names?.Select(Commands.Normalize).ToArray();
    var size = all.Where(e => !e.IsDirectory && (wanted == null || wanted.Any(x => Commands.IsAtOrBelow(Commands.Normalize(e.Name), x)))).Sum(e => e.OriginalSize);
    Progress.Current?.Phase("extracting", size, () => Progress.BytesBelow(dest) - before);
    var raw = Wanted(all, names, dest);
    s.Position = 0;
    ops.Extract(s, dest, password, raw);
    EmptyFolders(all, names, dest);
  }

  /// <summary>The stored names <paramref name="names"/> ask for (a folder with everything below it),
  /// their folders made in <paramref name="dest"/>; null for everything.</summary>
  private static string[]? Wanted(List<ArchiveEntry> all, string[]? names, string dest) {
    if (names == null) return null;
    var wanted = names.Select(Commands.Normalize).ToArray();
    var raw = all.Where(e => wanted.Any(x => Commands.IsAtOrBelow(Commands.Normalize(e.Name), x))).Select(e => e.Name).ToArray();
    if (raw.Length == 0) throw new FileNotFoundException($"No such entry on the drive: {string.Join(", ", names)}");
    foreach (var e in all.Where(e => e.IsDirectory && wanted.Any(x => Commands.IsAtOrBelow(Commands.Normalize(e.Name), x))))
      Directory.CreateDirectory(Path.Combine(dest, Commands.Normalize(e.Name)));
    return raw;
  }

  /// <summary>Empty folders, which many readers' extractors skip.</summary>
  private static void EmptyFolders(List<ArchiveEntry> all, string[]? names, string dest) {
    if (names != null) return;
    foreach (var e in all.Where(e => e.IsDirectory || e.Name.EndsWith('/')))
      if (Commands.Normalize(e.Name) is { Length: > 0 } dir && !dir.Split('/').Any(p => p is ".." or "."))
        Directory.CreateDirectory(Path.Combine(dest, dir));
  }

  // ── Writing ─────────────────────────────────────────────────────────

  /// <summary>The volume's in-place editor, or the refusal that says why the volume stays as it is.</summary>
  private static (IArchiveModifiable Editor, IArchiveFormatOperations Ops) Editor(Device d, Stream s) {
    var format = Detect(d, s, null);
    if (ReadOnlyReason(d, format, null) is { } why) throw new NotSupportedException(why);
    var ops = Ops(format);
    return ops is IArchiveModifiable editor ? (editor, ops) : throw new NotSupportedException($"{format} volumes cannot be changed.");
  }

  /// <summary>
  /// Adds files and folders; a file of the same name is replaced. One edit through
  /// <see cref="Device.Change"/>: the replaced file's removal and the addition reach the device
  /// together or not at all, and are on it before the answer.
  /// </summary>
  public static void Add(Device d, IReadOnlyList<AddItem> items, string? password) {
    var inputs = new List<ArchiveInput>();
    foreach (var item in items) Commands.Expand(item, inputs);
    if (inputs.Count == 0) return;
    d.Change(s => {
      var (editor, ops) = Editor(d, s);
      Progress.Current?.Phase("adding", inputs.Where(i => !i.IsDirectory && File.Exists(i.FullPath)).Sum(i => new FileInfo(i.FullPath).Length));
      var listing = ListOf(ops, s, password);
      var existing = listing.Select(e => Commands.Normalize(e.Name)).ToHashSet(StringComparer.Ordinal);
      // Replacing a file means dropping the old entry first, as for an image.
      var replaced = inputs.Where(i => !i.IsDirectory && existing.Contains(Commands.Normalize(i.EntryName))).Select(i => Commands.Normalize(i.EntryName)).ToHashSet(StringComparer.Ordinal);
      var options = new ArchiveMutationOptions { Password = password };
      if (replaced.Count > 0) {
        s.Position = 0;
        editor.Remove(s, listing.Where(e => replaced.Contains(Commands.Normalize(e.Name))).Select(e => e.Name).ToArray(), options);
      }
      var fresh = inputs.Where(i => !i.IsDirectory || !existing.Contains(Commands.Normalize(i.EntryName)))
        .Select(i => new ArchiveInputInfo(i.FullPath, i.EntryName, i.IsDirectory)).ToList();
      if (fresh.Count > 0) {
        s.Position = 0;
        editor.Add(s, fresh, options);
      }
      ReadsBack(s, ops, password, inputs.Select(i => Commands.Normalize(i.EntryName)), []);
    });
  }

  /// <summary>Removes entries; a folder goes with everything below it. One edit through <see cref="Device.Change"/>.</summary>
  public static void Remove(Device d, string[] names, string? password) {
    d.Change(s => {
      var (editor, ops) = Editor(d, s);
      var wanted = names.Select(Commands.Normalize).Where(n => n.Length > 0).ToArray();
      var raw = ListOf(ops, s, password).Where(e => wanted.Any(n => Commands.IsAtOrBelow(Commands.Normalize(e.Name), n))).Select(e => e.Name).ToArray();
      if (raw.Length == 0) return;
      s.Position = 0;
      editor.Remove(s, raw, new ArchiveMutationOptions { Password = password });
      ReadsBack(s, ops, password, [], raw.Select(Commands.Normalize));
    });
  }

  /// <summary>
  /// The edited volume, still held back from the drive, read again by the format's own reader: it has
  /// to be the same file system, list every entry the edit added and none it removed. Anything else —
  /// an editor that left the volume unreadable, a rebuild that dropped what it did not understand —
  /// throws, and <see cref="Device.Change"/> writes nothing.
  /// </summary>
  private static void ReadsBack(Stream s, IArchiveFormatOperations ops, string? password, IEnumerable<string> added, IEnumerable<string> removed) {
    List<ArchiveEntry> listing;
    try {
      s.Position = 0;
      var format = FormatDetector.DetectByContent(s);
      s.Position = 0;
      if (format == F.Unknown || Ops(format).GetType() != ops.GetType()) throw new InvalidDataException("it no longer reads as the same file system");
      listing = ListOf(ops, s, password);
    } catch (Exception e) {
      throw new InvalidDataException($"The edit was not written: the volume it made does not read back ({e.Message}).", e);
    }
    // A folder counts where something lies below it (not every file system lists folders of their
    // own), and a name in another case where the file system stores names in one case only.
    var names = listing.Select(e => Commands.Normalize(e.Name)).ToHashSet(StringComparer.OrdinalIgnoreCase);
    bool There(string n) => names.Contains(n) || names.Any(x => x.StartsWith(n + "/", StringComparison.OrdinalIgnoreCase));
    if (added.FirstOrDefault(n => n.Length > 0 && !There(n)) is { } missing)
      throw new InvalidDataException($"The edit was not written: '{missing}' is not on the volume it made.");
    var exact = listing.Select(e => Commands.Normalize(e.Name)).ToHashSet(StringComparer.Ordinal);
    if (removed.FirstOrDefault(exact.Contains) is { } left)
      throw new InvalidDataException($"The edit was not written: '{left}' is still on the volume it made.");
  }

  /// <summary>Creates an empty folder, stamped with the current time.</summary>
  public static void Mkdir(Device d, string name, string? password) {
    var temp = Directory.CreateTempSubdirectory("fb-archive-mkdir-");
    try {
      var empty = Directory.CreateDirectory(Path.Combine(temp.FullName, "d"));
      Add(d, [new AddItem(empty.FullName, name.TrimEnd('/'))], password);
    } finally {
      try { temp.Delete(true); } catch (IOException) { }
    }
  }

  /// <summary>Renames or moves an entry (and everything below it): read out, removed, and added under the new name.</summary>
  public static void Rename(Device d, string from, string to, string? password) {
    var src = Commands.Normalize(from);
    var dst = Commands.Normalize(to);
    if (src.Length == 0 || dst.Length == 0) throw new ProtocolException("empty entry name");
    if (src == dst) return;
    if (Commands.IsAtOrBelow(dst, src)) throw new InvalidOperationException("Cannot move a folder into itself.");
    List<ArchiveEntry> entries;
    using (var s = d.Open()) {
      var (_, ops) = Editor(d, s);
      entries = ListOf(ops, s, password);
    }
    var names = entries.Select(e => Commands.Normalize(e.Name)).ToHashSet(StringComparer.Ordinal);
    if (names.Any(n => Commands.IsAtOrBelow(n, dst))) throw new IOException($"'{dst}' already exists on the drive.");
    if (!entries.Any(e => Commands.IsAtOrBelow(Commands.Normalize(e.Name), src))) throw new FileNotFoundException($"No such entry on the drive: {from}");
    var temp = Directory.CreateTempSubdirectory("fb-archive-rename-");
    try {
      Extract(d, temp.FullName, [src], password, null);
      var staged = Path.Combine(temp.FullName, src);
      if (!File.Exists(staged) && !Directory.Exists(staged)) Directory.CreateDirectory(staged);
      // Added first, removed second: a drive that is too full for the copy keeps the original.
      Add(d, [new AddItem(staged, dst)], password);
      Remove(d, [src], password);
    } finally {
      try { temp.Delete(true); } catch (IOException) { }
    }
  }
}
