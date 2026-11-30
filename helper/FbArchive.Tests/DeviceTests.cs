using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace FbArchive.Tests;

/// <summary>
/// Drives opened without mounting (README: *Drives this computer cannot mount*): the helper reads and
/// writes a handed-over device in whole blocks, keeps its size, and edits only in place. The volumes
/// here are images made by the real mkfs tools, handed to the helper as an open file exactly as a
/// device is, and the real fsck tools check what the edits left.
/// </summary>
[TestFixture]
public class DeviceTests {

  private static string? Tool(string name) =>
    new[] { "/usr/bin", "/usr/sbin", "/sbin", "/bin" }.Select(d => Path.Combine(d, name)).FirstOrDefault(File.Exists);

  private static (int Code, string Output) Run(string exe, params string[] args) {
    var psi = new ProcessStartInfo(exe) { RedirectStandardOutput = true, RedirectStandardError = true };
    foreach (var a in args) psi.ArgumentList.Add(a);
    using var p = Process.Start(psi)!;
    var output = p.StandardOutput.ReadToEnd() + p.StandardError.ReadToEnd();
    p.WaitForExit();
    return (p.ExitCode, output);
  }

  /// <summary>Block access that refuses any piece not covering whole blocks at block offsets, except the device's short last block.</summary>
  private sealed class StrictBlocks(byte[] disk) : IBlockAccess {
    public int Reads, Writes;
    private void Check(long offset, int count) {
      Assert.That(offset % DeviceStream.BlockSize, Is.Zero, $"offset {offset} is not on a block");
      var end = offset + count;
      Assert.That(count % DeviceStream.BlockSize == 0 || end == disk.Length, Is.True, $"{count} bytes at {offset} are not whole blocks");
      Assert.That(end, Is.LessThanOrEqualTo(disk.Length));
    }
    public int Read(long offset, Span<byte> buffer) {
      Check(offset, buffer.Length);
      ++Reads;
      disk.AsSpan((int)offset, buffer.Length).CopyTo(buffer);
      return buffer.Length;
    }
    public void Write(long offset, ReadOnlySpan<byte> buffer) {
      Check(offset, buffer.Length);
      ++Writes;
      buffer.CopyTo(disk.AsSpan((int)offset));
    }
    public void Flush() { }
  }

  [Test]
  public void EveryReadAndWriteReachesTheDeviceInWholeBlocks() {
    // A device whose size is no multiple of the block (as a 512-byte-sector drive can be).
    var size = 5 * DeviceStream.BlockSize + 1536;
    var disk = new byte[size];
    var model = new byte[size];
    var rng = new Random(7);
    rng.NextBytes(disk);
    disk.CopyTo(model, 0);
    using var s = new DeviceStream(new StrictBlocks(disk), size, writable: true);
    foreach (var (at, count) in new[] { (0, 1), (1, 4095), (4095, 2), (100, 3 * DeviceStream.BlockSize), (4096, 8192), (size - 700, 700), (size - 5000, 5000), (3, size - 3) }) {
      var data = new byte[count];
      rng.NextBytes(data);
      s.Position = at;
      s.Write(data);
      data.CopyTo(model, at);
      Assert.That(disk, Is.EqualTo(model), $"after writing {count} bytes at {at}");
      var back = new byte[count + 10];
      s.Position = at;
      var n = s.Read(back);
      Assert.That(n, Is.EqualTo(Math.Min(count + 10, size - at)));
      Assert.That(back.AsSpan(0, n).ToArray(), Is.EqualTo(model.AsSpan(at, n).ToArray()));
    }
    s.Position = size;
    Assert.That(s.Read(new byte[10]), Is.Zero, "nothing past the end");
  }

  [Test]
  public void ADeviceKeepsItsSizeAndARefusedWriteChangesNothing() {
    var disk = new byte[3 * DeviceStream.BlockSize];
    var blocks = new StrictBlocks(disk);
    using var s = new DeviceStream(blocks, disk.Length, writable: true);
    s.SetLength(disk.Length); // what the in-place editors do after writing the volume back
    Assert.Throws<NotSupportedException>(() => s.SetLength(0), "a rebuild truncates first");
    Assert.Throws<NotSupportedException>(() => s.SetLength(disk.Length + 1));
    s.Position = disk.Length - 2;
    Assert.Throws<NotSupportedException>(() => s.Write(new byte[3]));
    Assert.That(blocks.Writes, Is.Zero);
    using var ro = new DeviceStream(blocks, disk.Length, writable: false);
    Assert.That(ro.CanWrite, Is.False);
    Assert.Throws<NotSupportedException>(() => ro.Write(new byte[1]));
    Assert.That(blocks.Writes, Is.Zero);
  }

  [Test]
  public void AnEditReachesTheDeviceOnlyWhenItFinishesAndOnlyWhereItChangedSomething() {
    var disk = new byte[4 * DeviceStream.BlockSize];
    new Random(3).NextBytes(disk);
    var before = (byte[])disk.Clone();
    var blocks = new StrictBlocks(disk);
    var d = new Device("/dev/fb-test-staged", blocks, disk.Length, writable: true);
    d.Change(s => {
      s.Write(before.AsSpan(0, 2 * DeviceStream.BlockSize)); // what a FAT editor does: the volume back as it was
      s.Position = 2 * DeviceStream.BlockSize + 10;
      s.Write("changed"u8);
      var back = new byte[7];
      s.Position = 2 * DeviceStream.BlockSize + 10;
      s.ReadExactly(back);
      Assert.That(back, Is.EqualTo("changed"u8.ToArray()), "the edit reads what it wrote");
      Assert.That(disk, Is.EqualTo(before), "nothing reaches the drive while the edit runs");
      s.SetLength(disk.Length);
    });
    Assert.That(blocks.Writes, Is.EqualTo(1), "only the one block that differs is written");
    Assert.That(disk.AsSpan(2 * DeviceStream.BlockSize + 10, 7).ToArray(), Is.EqualTo("changed"u8.ToArray()));
  }

  [Test]
  public void AnEditThatWouldChangeTheSizeIsRefusedWithNothingWritten() {
    var disk = new byte[4 * DeviceStream.BlockSize];
    new Random(5).NextBytes(disk);
    var before = (byte[])disk.Clone();
    var blocks = new StrictBlocks(disk);
    var d = new Device("/dev/fb-test-rebuild", blocks, disk.Length, writable: true);
    // A rebuild: a smaller volume written from the start, then the stream cut to its length.
    Assert.Throws<NotSupportedException>(() => d.Change(s => {
      s.Position = 0;
      s.Write(new byte[2 * DeviceStream.BlockSize]);
      s.SetLength(2 * DeviceStream.BlockSize);
    }));
    Assert.That(blocks.Writes, Is.Zero);
    Assert.That(disk, Is.EqualTo(before));
  }

  // ── Real volumes ────────────────────────────────────────────────────

  private static DirectoryInfo Scratch() => Directory.CreateTempSubdirectory("fb-device-");

  /// <summary>The image handed over as a drive: an open handle, its size measured, never its path opened by the commands.</summary>
  private static Device AsDevice(string image, bool writable = true) {
    var handle = File.OpenHandle(image, FileMode.Open, writable ? FileAccess.ReadWrite : FileAccess.Read, FileShare.ReadWrite);
    // Named by a path that is no file, as /dev/sdb1 is none the helper may open.
    return new Device("/dev/fb-test-" + Path.GetFileName(image), new HandleBlocks(handle), RandomAccess.GetLength(handle), writable);
  }

  private static JsonElement Listing(Device d) {
    using var buffer = new MemoryStream();
    using (var w = new Utf8JsonWriter(buffer)) {
      w.WriteStartObject();
      DeviceCommands.List(w, d, null, null);
      w.WriteEndObject();
    }
    return JsonDocument.Parse(buffer.ToArray()).RootElement.Clone();
  }

  private static List<string> Names(JsonElement listing) =>
    listing.GetProperty("entries").EnumerateArray().Select(e => e.GetProperty("name").GetString()!).OrderBy(n => n, StringComparer.Ordinal).ToList();

  private static string Sha(string path) => Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(path)));

  /// <summary>Makes an image of <paramref name="mb"/> MiB with the real tool, or answers null where it is missing.</summary>
  private static string? Make(DirectoryInfo root, string name, int mb, string tool, params string[] args) {
    if (Tool(tool) is not { } exe) return null;
    var img = Path.Combine(root.FullName, name);
    using (var f = File.Create(img)) f.SetLength(mb * 1024L * 1024);
    var (code, output) = Run(exe, [.. args, img]);
    Assert.That(code, Is.Zero, output);
    return img;
  }

  private static void Edit(Device d, DirectoryInfo root, bool folders) {
    var src = Directory.CreateDirectory(Path.Combine(root.FullName, "src"));
    File.WriteAllText(Path.Combine(src.FullName, "hello.txt"), "hello from failBrauwser");
    File.WriteAllBytes(Path.Combine(src.FullName, "big.bin"), Enumerable.Range(0, 300_000).Select(i => (byte)(i * 31)).ToArray());
    DeviceCommands.Add(d, [new(Path.Combine(src.FullName, "hello.txt"), "hello.txt"), new(Path.Combine(src.FullName, "big.bin"), "big.bin")], null);
    if (folders) {
      DeviceCommands.Mkdir(d, "photos", null);
      DeviceCommands.Add(d, [new(Path.Combine(src.FullName, "hello.txt"), "photos/inside.txt")], null);
    }
    DeviceCommands.Rename(d, "big.bin", "moved.bin", null);
    File.WriteAllText(Path.Combine(src.FullName, "hello.txt"), "replaced");
    DeviceCommands.Add(d, [new(Path.Combine(src.FullName, "hello.txt"), "hello.txt")], null);
    DeviceCommands.Remove(d, ["moved.bin"], null);

    var names = Names(Listing(d));
    Assert.That(names, Does.Contain("hello.txt"));
    Assert.That(names, Does.Not.Contain("big.bin").And.Not.Contain("moved.bin"));
    if (folders) Assert.That(names, Does.Contain("photos").And.Contain("photos/inside.txt"));
    var x = Path.Combine(root.FullName, "x");
    DeviceCommands.Extract(d, x, null, null, null);
    Assert.That(File.ReadAllText(Path.Combine(x, "hello.txt")), Is.EqualTo("replaced"));
    if (folders) Assert.That(File.ReadAllText(Path.Combine(x, "photos", "inside.txt")), Is.EqualTo("hello from failBrauwser"));
  }

  [Test]
  public void AFatDriveIsReadAndEditedInPlace() {
    var root = Scratch();
    try {
      if (Make(root, "fat.img", 64, "mkfs.vfat", "-F", "32", "-n", "STICK") is not { } img) { Assert.Ignore("mkfs.vfat missing"); return; }
      var size = new FileInfo(img).Length;
      using (var d = AsDevice(img)) {
        var listing = Listing(d);
        Assert.That(listing.GetProperty("format").GetString(), Is.EqualTo("Fat"));
        Assert.That(listing.GetProperty("writable").GetBoolean(), Is.True);
        Edit(d, root, folders: true);
      }
      Assert.That(new FileInfo(img).Length, Is.EqualTo(size), "a drive keeps its size");
      if (Tool("fsck.fat") is { } fsck) Assert.That(Run(fsck, "-n", img).Code, Is.Zero, Run(fsck, "-n", img).Output);
      if (Tool("mdir") is { } mdir) Assert.That(Run(mdir, "-i", img, "::/PHOTOS").Output, Does.Contain("inside").IgnoreCase);
      if (Tool("dosfslabel") is { } label) Assert.That(Run(label, img).Output, Does.Contain("STICK"), "the label is kept");
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AnExtDriveIsReadAndEditedInPlace() {
    var root = Scratch();
    try {
      if (Make(root, "ext.img", 32, "mkfs.ext4", "-q", "-L", "linuxstick") is not { } img) { Assert.Ignore("mkfs.ext4 missing"); return; }
      var size = new FileInfo(img).Length;
      using (var d = AsDevice(img)) {
        Assert.That(Listing(d).GetProperty("format").GetString(), Is.EqualTo("Ext"));
        Edit(d, root, folders: true);
      }
      Assert.That(new FileInfo(img).Length, Is.EqualTo(size));
      if (Tool("e2fsck") is { } fsck) {
        var (code, output) = Run(fsck, "-fn", img);
        Assert.That(code, Is.Zero, output);
      }
      if (Tool("debugfs") is { } debugfs) {
        Assert.That(Run(debugfs, "-R", "cat /hello.txt", img).Output, Does.Contain("replaced"));
        Assert.That(Run(debugfs, "-R", "ls /photos", img).Output, Does.Contain("inside.txt"));
      }
      if (Tool("e2label") is { } label) Assert.That(Run(label, img).Output, Does.Contain("linuxstick"), "the label is kept");
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AnExFatDriveIsEditedInItsTopFolder() {
    var root = Scratch();
    try {
      if (Make(root, "exfat.img", 64, "mkfs.exfat", "-L", "CARD") is not { } img) { Assert.Ignore("mkfs.exfat missing"); return; }
      var size = new FileInfo(img).Length;
      using (var d = AsDevice(img)) {
        Assert.That(Listing(d).GetProperty("format").GetString(), Is.EqualTo("ExFat"));
        Edit(d, root, folders: false);
      }
      Assert.That(new FileInfo(img).Length, Is.EqualTo(size));
      if (Tool("fsck.exfat") is { } fsck) {
        var (code, output) = Run(fsck, "-n", img);
        Assert.That(code, Is.Zero, output);
      }
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AnNtfsDriveIsReadAndEditedInPlace() {
    var root = Scratch();
    try {
      if (Make(root, "ntfs.img", 64, "mkntfs", "-q", "-F", "-f", "-L", "WINSTICK") is not { } img) { Assert.Ignore("mkntfs missing"); return; }
      var size = new FileInfo(img).Length;
      using (var d = AsDevice(img)) {
        Assert.That(Listing(d).GetProperty("format").GetString(), Is.EqualTo("Ntfs"));
        Edit(d, root, folders: true);
      }
      Assert.That(new FileInfo(img).Length, Is.EqualTo(size));
      if (Tool("ntfsls") is { } ls) {
        var (code, output) = Run(ls, img);
        Assert.That(code, Is.Zero, output);
        Assert.That(output, Does.Contain("hello.txt").And.Contain("photos"));
      }
      if (Tool("ntfsfix") is { } fix) {
        var (code, output) = Run(fix, "--no-action", img);
        Assert.That(code, Is.Zero, output);
      }
    } finally {
      root.Delete(true);
    }
  }

  /// <summary>
  /// ReiserFS, which Linux dropped in 6.13 and Windows never had: made by the real mkfs.reiserfs,
  /// edited through its in-place S+tree editor, and judged by the real reiserfsck afterwards.
  /// </summary>
  [Test]
  public void AReiserFsDriveIsReadAndEditedInPlace() {
    var root = Scratch();
    try {
      if (Make(root, "reiser.img", 64, "mkfs.reiserfs", "-q", "-f", "-l", "OLDLINUX") is not { } img) { Assert.Ignore("mkfs.reiserfs missing"); return; }
      var size = new FileInfo(img).Length;
      using (var d = AsDevice(img)) {
        var listing = Listing(d);
        Assert.That(listing.GetProperty("format").GetString(), Is.EqualTo("ReiserFs"));
        Assert.That(listing.GetProperty("writable").GetBoolean(), Is.True, listing.ToString());
        Edit(d, root, folders: true);
      }
      Assert.That(new FileInfo(img).Length, Is.EqualTo(size), "a drive keeps its size");
      if (Tool("reiserfsck") is { } fsck) {
        var (code, output) = Run(fsck, "--check", "--yes", "-q", img);
        Assert.That(code, Is.Zero, output);
      }
      if (Tool("debugreiserfs") is { } debug) Assert.That(Run(debug, img).Output, Does.Contain("OLDLINUX"), "the label is kept");
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void ANewFolderOnAReiserFsDriveIsThereOrTheRequestIsRefused() {
    var root = Scratch();
    try {
      if (Make(root, "reiser.img", 64, "mkfs.reiserfs", "-q", "-f") is not { } img) { Assert.Ignore("mkfs.reiserfs missing"); return; }
      using (var d = AsDevice(img)) {
        DeviceCommands.Mkdir(d, "empty", null);
        DeviceCommands.Mkdir(d, "a/b", null);
        DeviceCommands.Mkdir(d, "empty", null);
        Assert.That(Names(Listing(d)), Does.Contain("empty").And.Contain("a").And.Contain("a/b"), "a folder that was answered as made is there");
      }
      if (Tool("reiserfsck") is { } fsck) {
        var (code, output) = Run(fsck, "--check", "--yes", "-q", img);
        Assert.That(code, Is.Zero, output);
      }
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AReiserFsEditThatWouldWriteTheVolumeAnewIsRefusedWithNothingWritten() {
    var root = Scratch();
    try {
      if (Make(root, "reiser.img", 64, "mkfs.reiserfs", "-q", "-f") is not { } img) { Assert.Ignore("mkfs.reiserfs missing"); return; }
      var before = Sha(img);
      var file = Path.Combine(root.FullName, "a.txt");
      File.WriteAllText(file, "x");
      // Past 200 bytes of path the in-place editor hands the edit to the rebuild of the whole volume.
      var deep = string.Join('/', Enumerable.Repeat(new string('d', 50), 5)) + "/a.txt";
      using (var d = AsDevice(img)) Assert.Throws<NotSupportedException>(() => DeviceCommands.Add(d, [new(file, deep)], null));
      Assert.That(Sha(img), Is.EqualTo(before), "not a byte written");
    } finally {
      root.Delete(true);
    }
  }

  /// <summary>One file system of the sweep: how the real tools make it and check it.</summary>
  private sealed record Kind(string Name, string Mkfs, int Mb, string[] Args, string? Fsck = null, string[]? FsckArgs = null, bool FromFolder = false);

  /// <summary>
  /// Every file system this machine can make, made by its own mkfs and handed over as a drive. Each
  /// edit either reaches the volume — and the file system's own fsck, where the machine has one,
  /// finds it clean — or is refused with not a byte of the volume changed. Nothing in between: a
  /// drive is never left damaged. The report names what each file system came to.
  /// </summary>
  [Test]
  public void EveryFileSystemIsEditedCleanlyOrLeftExactlyAsItWas() {
    Kind[] kinds = [
      new("FAT32", "mkfs.vfat", 64, ["-F", "32"], "fsck.fat", ["-n"]),
      new("FAT16", "mkfs.msdos", 32, [], "fsck.fat", ["-n"]),
      new("exFAT", "mkfs.exfat", 64, [], "fsck.exfat", ["-n"]),
      new("ext2", "mkfs.ext2", 32, ["-q", "-F"], "e2fsck", ["-fn"]),
      new("ext3", "mkfs.ext3", 32, ["-q", "-F"], "e2fsck", ["-fn"]),
      new("ext4", "mkfs.ext4", 32, ["-q", "-F"], "e2fsck", ["-fn"]),
      new("NTFS", "mkfs.ntfs", 64, ["-q", "-F", "-f"], "ntfsfix", ["--no-action"]),
      new("ReiserFS", "mkfs.reiserfs", 64, ["-q", "-f"], "reiserfsck", ["--check", "--yes", "-q"]),
      new("Btrfs", "mkfs.btrfs", 256, ["-q", "-f"], "btrfs", ["check", "--readonly"]),
      new("XFS", "mkfs.xfs", 320, ["-q", "-f"], "xfs_repair", ["-n", "-f"]),
      new("F2FS", "mkfs.f2fs", 128, ["-q", "-f"], "fsck.f2fs", ["--dry-run"]),
      new("NILFS2", "mkfs.nilfs2", 128, ["-q", "-f", "-B", "1024"]),
      new("JFS", "mkfs.jfs", 64, ["-q"], "fsck.jfs", ["-n", "-f"]),
      new("bcachefs", "mkfs.bcachefs", 256, ["-f"], "bcachefs", ["fsck", "-n"]),
      new("GFS2", "mkfs.gfs2", 256, ["-O", "-p", "lock_nolock", "-j", "1"], "fsck.gfs2", ["-n"]),
      new("OCFS2", "mkfs.ocfs2", 256, ["-q", "-F", "-M", "local"], "fsck.ocfs2", ["-n"]),
      new("HFS+", "mkfs.hfsplus", 64, [], "fsck.hfsplus", ["-n", "-f"]),
      new("APFS", "mkfs.apfs", 128, [], "fsck.apfs", []),
      new("Minix", "mkfs.minix", 16, [], "fsck.minix", ["-f"]),
      new("UDF", "mkfs.udf", 64, []),
      new("BFS", "mkfs.bfs", 16, []),
      new("cramfs", "mkfs.cramfs", 0, [], "fsck.cramfs", [], FromFolder: true),
      new("EROFS", "mkfs.erofs", 0, [], "fsck.erofs", [], FromFolder: true),
      new("SquashFS", "mksquashfs", 0, [], FromFolder: true),
    ];
    var report = new List<string>();
    var damaged = new List<string>();
    foreach (var k in kinds) {
      var root = Scratch();
      try {
        if (Tool(k.Mkfs) is not { } mkfs) { report.Add($"{k.Name}: {k.Mkfs} missing"); continue; }
        var src = Directory.CreateDirectory(Path.Combine(root.FullName, "made"));
        File.WriteAllText(Path.Combine(src.FullName, "made.txt"), "made by " + k.Mkfs);
        var img = Path.Combine(root.FullName, "volume.img");
        (int Code, string Output) made;
        if (k.FromFolder) {
          made = k.Mkfs switch {
            "mksquashfs" => Run(mkfs, src.FullName, img, "-quiet", "-noappend"),
            "mkfs.erofs" => Run(mkfs, img, src.FullName),
            _ => Run(mkfs, src.FullName, img),
          };
        } else {
          using (var f = File.Create(img)) f.SetLength(k.Mb * 1024L * 1024);
          made = Run(mkfs, [.. k.Args, img]);
        }
        if (made.Code != 0) { report.Add($"{k.Name}: {k.Mkfs} failed here ({made.Output.Trim().Split('\n').LastOrDefault()})"); continue; }

        using var d = AsDevice(img);
        JsonElement listing;
        try { listing = Listing(d); } catch (Exception e) { report.Add($"{k.Name}: not readable ({e.GetType().Name}: {e.Message})"); continue; }
        var format = listing.GetProperty("format").GetString();
        if (k.FromFolder && !Names(listing).Contains("made.txt")) damaged.Add($"{k.Name}: read as {format} without the file mkfs put there");
        if (!listing.GetProperty("writable").GetBoolean()) {
          var before = Sha(img);
          var probe = Path.Combine(root.FullName, "probe.txt");
          File.WriteAllText(probe, "x");
          try { DeviceCommands.Add(d, [new(probe, "probe.txt")], null); damaged.Add($"{k.Name}: read-only, yet an edit went through"); } catch (Exception) { }
          if (Sha(img) != before) damaged.Add($"{k.Name}: read-only, yet the volume changed");
          report.Add($"{k.Name}: read ({format}), read-only: {listing.GetProperty("readonly_reason").GetString()}");
          continue;
        }

        var work = Directory.CreateDirectory(Path.Combine(root.FullName, "work"));
        File.WriteAllText(Path.Combine(work.FullName, "hello.txt"), "hello from failBrauwser");
        File.WriteAllBytes(Path.Combine(work.FullName, "big.bin"), Enumerable.Range(0, 300_000).Select(i => (byte)(i * 31)).ToArray());
        (string Step, Action Edit)[] steps = [
          ("add a small file", () => DeviceCommands.Add(d, [new(Path.Combine(work.FullName, "hello.txt"), "hello.txt")], null)),
          ("add a 300 KB file", () => DeviceCommands.Add(d, [new(Path.Combine(work.FullName, "big.bin"), "big.bin")], null)),
          ("add into a new folder", () => DeviceCommands.Add(d, [new(Path.Combine(work.FullName, "hello.txt"), "photos/inside.txt")], null)),
          ("remove a file", () => DeviceCommands.Remove(d, ["hello.txt"], null)),
        ];
        var added = false;
        var outcome = new List<string>();
        foreach (var (step, edit) in steps) {
          if (step == "remove a file" && !added) { outcome.Add("remove a file: nothing was added to remove"); continue; }
          var before = Sha(img);
          try {
            edit();
          } catch (Exception e) {
            if (Sha(img) != before) damaged.Add($"{k.Name}: '{step}' was refused, yet the volume changed");
            outcome.Add($"{step}: refused ({e.Message.Split('\n')[0]})");
            continue;
          }
          if (k.Fsck != null && Tool(k.Fsck) is { } fsck) {
            var (code, output) = Run(fsck, [.. k.FsckArgs ?? [], img]);
            if (code != 0) { damaged.Add($"{k.Name}: after '{step}' {k.Fsck} answers {code}: {output.Trim().Split('\n').LastOrDefault()}"); break; }
          }
          if (step == "add a small file") added = true;
          outcome.Add($"{step}: done{(k.Fsck != null && Tool(k.Fsck) != null ? ", " + k.Fsck + " clean" : ", no fsck here")}");
        }
        report.Add($"{k.Name}: read ({format}), " + string.Join("; ", outcome));
      } finally {
        root.Delete(true);
      }
    }
    TestContext.Out.WriteLine(string.Join("\n", report));
    Assert.That(damaged, Is.Empty, string.Join("\n", report));
  }

  [Test]
  public void ADriveOpenedReadOnlyIsListedButNeverWritten() {
    var root = Scratch();
    try {
      if (Make(root, "ro.img", 32, "mkfs.vfat") is not { } img) { Assert.Ignore("mkfs.vfat missing"); return; }
      var before = Sha(img);
      using (var d = AsDevice(img, writable: false)) {
        var listing = Listing(d);
        Assert.That(listing.GetProperty("writable").GetBoolean(), Is.False);
        var file = Path.Combine(root.FullName, "a.txt");
        File.WriteAllText(file, "x");
        Assert.Throws<NotSupportedException>(() => DeviceCommands.Add(d, [new(file, "a.txt")], null));
      }
      Assert.That(Sha(img), Is.EqualTo(before));
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AWholeDriveShowsItsPartitionsAndTheirFilesReadOnly() {
    var root = Scratch();
    try {
      if (Tool("sfdisk") is not { } sfdisk || Tool("mkfs.vfat") is not { } mkfs || Tool("mcopy") is not { } mcopy) { Assert.Ignore("sfdisk, mkfs.vfat or mcopy missing"); return; }
      // A partition made on its own, then placed into a drive with a partition table at 1 MiB.
      var part = Make(root, "part.img", 16, "mkfs.vfat", "-n", "PART1")!;
      var text = Path.Combine(root.FullName, "note.txt");
      File.WriteAllText(text, "on the first partition");
      Assert.That(Run(mcopy, "-i", part, text, "::/note.txt").Code, Is.Zero);
      var disk = Path.Combine(root.FullName, "disk.img");
      using (var f = File.Create(disk)) f.SetLength(20L * 1024 * 1024);
      var psi = new ProcessStartInfo(sfdisk) { RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true };
      psi.ArgumentList.Add("--quiet");
      psi.ArgumentList.Add(disk);
      using (var p = Process.Start(psi)!) {
        p.StandardInput.Write("label: dos\nstart=2048, size=32768, type=c\n");
        p.StandardInput.Close();
        p.StandardOutput.ReadToEnd();
        p.WaitForExit();
        Assert.That(p.ExitCode, Is.Zero, p.StandardError.ReadToEnd());
      }
      using (var dst = new FileStream(disk, FileMode.Open, FileAccess.Write)) {
        dst.Position = 2048L * 512;
        using var src = File.OpenRead(part);
        src.CopyTo(dst);
      }
      using var d = AsDevice(disk, writable: true);
      var listing = Listing(d);
      Assert.That(listing.GetProperty("writable").GetBoolean(), Is.False, "a partition table is no file system to edit");
      // Each partition is a folder holding its files, read where they are.
      var note = Names(listing).Single(n => n.EndsWith("/note.txt", StringComparison.Ordinal));
      Assert.That(note, Does.StartWith("Partition1"));
      var x = Path.Combine(root.FullName, "x");
      DeviceCommands.Extract(d, x, [note], null, null);
      Assert.That(File.ReadAllText(Path.Combine(x, note)), Is.EqualTo("on the first partition"));
      var file = Path.Combine(root.FullName, "a.txt");
      File.WriteAllText(file, "x");
      Assert.Throws<NotSupportedException>(() => DeviceCommands.Add(d, [new(file, note.Split('/')[0] + "/a.txt")], null));
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AChosenKindStillOpensReadOnly() {
    var root = Scratch();
    try {
      if (Make(root, "k.img", 32, "mkfs.vfat") is not { } img) { Assert.Ignore("mkfs.vfat missing"); return; }
      using var d = AsDevice(img);
      using var buffer = new MemoryStream();
      using (var w = new Utf8JsonWriter(buffer)) {
        w.WriteStartObject();
        DeviceCommands.List(w, d, null, "Fat");
        w.WriteEndObject();
      }
      var listing = JsonDocument.Parse(buffer.ToArray()).RootElement;
      Assert.That(listing.GetProperty("writable").GetBoolean(), Is.False);
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void AnUnreadableDriveIsReportedByItsPath() {
    var root = Scratch();
    try {
      var img = Path.Combine(root.FullName, "noise.img");
      File.WriteAllBytes(img, new byte[1024 * 1024]);
      using var d = AsDevice(img);
      var ex = Assert.Throws<NotSupportedException>(() => Listing(d));
      Assert.That(ex!.Message, Does.Contain(d.Path));
    } finally {
      root.Delete(true);
    }
  }

  [Test]
  public void RequestsNamingTheDeviceAreAnsweredFromIt() {
    var root = Scratch();
    try {
      if (Make(root, "r.img", 32, "mkfs.vfat") is not { } img) { Assert.Ignore("mkfs.vfat missing"); return; }
      // The helper's own start: the handle by number, as failBrauwser passes descriptor 3.
      using var handle = File.OpenHandle(img, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite);
      var raw = handle.DangerousGetHandle();
      var dup = new Microsoft.Win32.SafeHandles.SafeFileHandle(raw, ownsHandle: false);
      var device = new Device("/dev/fb-test-request", new HandleBlocks(dup), new FileInfo(img).Length, true);
      var line = $$"""{"id":4,"cmd":"list","archive":"/dev/fb-test-request"}""";
      var answer = JsonDocument.Parse(Device.While(device, () => Program.Handle(line, out _))).RootElement;
      Assert.That(answer.GetProperty("ok").GetBoolean(), Is.True, answer.ToString());
      Assert.That(answer.GetProperty("format").GetString(), Is.EqualTo("Fat"));
      // Another path is still a file path.
      var other = JsonDocument.Parse(Device.While(device, () => Program.Handle($$"""{"id":5,"cmd":"list","archive":"{{img.Replace("\\", "\\\\")}}"}""", out _))).RootElement;
      Assert.That(other.GetProperty("ok").GetBoolean(), Is.True);
      Assert.That(Encoding.UTF8.GetString(Device.While(device, () => Program.Handle("""{"id":6,"cmd":"list","archive":"/dev/fb-test-elsewhere"}""", out _))), Does.Contain("\"ok\":false"));
    } finally {
      root.Delete(true);
    }
  }
}
