using Microsoft.Win32.SafeHandles;

namespace FbArchive;

/// <summary>
/// The drive this helper was started for: <c>--device &lt;path&gt; &lt;fd&gt; &lt;size&gt; &lt;r|rw&gt;</c>.
/// failBrauwser opens the device (a partition, a whole drive, on Windows a volume) itself — directly,
/// through UDisks2 or through its privileged run — and hands the open file over as descriptor
/// <c>fd</c> (on Windows an inherited handle). Every request that names <see cref="Path"/> is answered
/// from that file; the path is never opened again, so nothing here needs more rights than the
/// window had when the device was handed to it.
/// </summary>
public sealed class Device : IDisposable {
  /// <summary>The device of this helper, when it was started for one.</summary>
  public static Device? Current { get; private set; }

  /// <summary>The path failBrauwser names the device by (<c>/dev/sdb1</c>, <c>\\.\E:</c>).</summary>
  public string Path { get; }
  /// <summary>Its size in bytes, as the window measured it (a block device's own size is not in its metadata).</summary>
  public long Size { get; }
  /// <summary>Whether it was opened for writing.</summary>
  public bool Writable { get; }

  private readonly IBlockAccess _blocks;

  public Device(string path, IBlockAccess blocks, long size, bool writable) {
    Path = path;
    _blocks = blocks;
    Size = size;
    Writable = writable;
  }

  /// <summary>Takes over the device named on the command line, if one was named.</summary>
  public static void StartIfAsked(string[] args) {
    var at = Array.IndexOf(args, "--device");
    if (at < 0) return;
    if (at + 4 >= args.Length || !long.TryParse(args[at + 2], out var raw) || !long.TryParse(args[at + 3], out var size) || size < 0)
      throw new ProtocolException("--device needs <path> <fd> <size> <r|rw>");
    var handle = new SafeFileHandle((IntPtr)raw, ownsHandle: true);
    Current = new Device(args[at + 1], new HandleBlocks(handle), size, args[at + 4] == "rw");
  }

  /// <summary>Answers requests from <paramref name="d"/> while <paramref name="f"/> runs, as <c>--device</c> makes it answer them for the helper's whole run.</summary>
  public static T While<T>(Device d, Func<T> f) {
    var saved = Current;
    Current = d;
    try { return f(); } finally { Current = saved; }
  }

  /// <summary>Whether a request's archive path names this device.</summary>
  public bool Names(string archive) => string.Equals(archive, Path, StringComparison.Ordinal);

  /// <summary>The whole device as a stream of fixed length, positioned at its start.</summary>
  public Stream Open() => new DeviceStream(_blocks, Size, Writable);

  /// <summary>Puts everything written so far onto the device itself.</summary>
  public void Flush() => _blocks.Flush();

  /// <summary>
  /// Runs one edit of the volume. What it writes is held back and reaches the device only when it
  /// finished: an edit that throws — a rebuild cut short by the device keeping its size, an editor
  /// that gave up — leaves the device as it was, and of what it wrote only the blocks that differ
  /// from the device are written, then put onto it before this returns.
  /// </summary>
  public void Change(Action<Stream> edit) {
    using var staged = new StagedBlocks(_blocks);
    using (var s = new DeviceStream(staged, Size, Writable)) edit(s);
    staged.Commit();
    _blocks.Flush();
  }

  public void Dispose() => (_blocks as IDisposable)?.Dispose();
}

/// <summary>Reads and writes a device at byte offsets, in whatever pieces the caller asks for.</summary>
public interface IBlockAccess {
  /// <summary>Reads from <paramref name="offset"/>; answers fewer bytes only at the device's end.</summary>
  int Read(long offset, Span<byte> buffer);
  void Write(long offset, ReadOnlySpan<byte> buffer);
  void Flush();
}

/// <summary>An open file or device handle, read and written at offsets (pread/pwrite, ReadFile at an offset).</summary>
public sealed class HandleBlocks(SafeFileHandle handle) : IBlockAccess, IDisposable {
  public int Read(long offset, Span<byte> buffer) {
    var total = 0;
    while (total < buffer.Length) {
      var n = RandomAccess.Read(handle, buffer[total..], offset + total);
      if (n <= 0) break;
      total += n;
    }
    return total;
  }

  public void Write(long offset, ReadOnlySpan<byte> buffer) => RandomAccess.Write(handle, buffer, offset);

  public void Flush() => RandomAccess.FlushToDisk(handle);

  public void Dispose() => handle.Dispose();
}

/// <summary>
/// A device as a stream: its length is the device's and cannot change, and every read and write
/// reaching the device covers whole <see cref="BlockSize"/> blocks at block offsets, as Windows
/// demands of a raw volume or disk (a part of a block is read, changed and written back whole).
/// A writer that would truncate or grow the volume — what a rebuild does first — is refused
/// before it has written anything.
/// </summary>
public sealed class DeviceStream(IBlockAccess blocks, long length, bool writable) : Stream {
  /// <summary>4 KiB: a multiple of every sector size in use (512 and 4096 bytes).</summary>
  public const int BlockSize = 4096;

  private long _position;

  public override bool CanRead => true;
  public override bool CanSeek => true;
  public override bool CanWrite => writable;
  public override long Length => length;

  public override long Position {
    get => _position;
    set => _position = value >= 0 ? value : throw new ArgumentOutOfRangeException(nameof(value));
  }

  public override long Seek(long offset, SeekOrigin origin) {
    Position = origin switch {
      SeekOrigin.Begin => offset,
      SeekOrigin.Current => _position + offset,
      SeekOrigin.End => length + offset,
      _ => throw new ArgumentOutOfRangeException(nameof(origin)),
    };
    return _position;
  }

  /// <summary>The device keeps its size: setting the length it has is allowed (in-place editors do), any other is refused.</summary>
  public override void SetLength(long value) {
    if (value == length) return;
    throw new NotSupportedException(
      $"A drive keeps its size: this edit would make the {length:N0}-byte volume {value:N0} bytes, so it was refused before anything was written.");
  }

  public override void Flush() { }

  public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

  public override int Read(Span<byte> buffer) {
    if (_position >= length || buffer.IsEmpty) return 0;
    var want = (int)Math.Min(buffer.Length, length - _position);
    var done = 0;
    while (done < want) {
      var at = _position + done;
      var inBlock = (int)(at % BlockSize);
      var blockStart = at - inBlock;
      var left = want - done;
      if (inBlock == 0 && left >= BlockSize) {
        // Whole blocks straight into the caller's buffer.
        var whole = left / BlockSize * BlockSize;
        var n = blocks.Read(at, buffer.Slice(done, whole));
        done += n;
        if (n < whole) break;
        continue;
      }
      var block = ReadBlock(blockStart, out var got);
      var take = Math.Min(left, Math.Max(0, got - inBlock));
      if (take <= 0) break;
      block.AsSpan(inBlock, take).CopyTo(buffer[done..]);
      done += take;
    }
    _position += done;
    return done;
  }

  public override void Write(byte[] buffer, int offset, int count) => Write(buffer.AsSpan(offset, count));

  public override void Write(ReadOnlySpan<byte> buffer) {
    if (!writable) throw new NotSupportedException("The drive was opened read-only.");
    if (_position + buffer.Length > length)
      throw new NotSupportedException(
        $"A drive keeps its size: this edit would write past the end of the {length:N0}-byte volume, so it was refused.");
    var done = 0;
    while (done < buffer.Length) {
      var at = _position + done;
      var inBlock = (int)(at % BlockSize);
      var blockStart = at - inBlock;
      var left = buffer.Length - done;
      if (inBlock == 0 && left >= BlockSize) {
        var whole = left / BlockSize * BlockSize;
        blocks.Write(at, buffer.Slice(done, whole));
        done += whole;
        continue;
      }
      // Part of a block: the block is read, changed and written back whole (only the device's
      // last block may be shorter, where the device itself ends).
      var block = ReadBlock(blockStart, out _);
      var take = Math.Min(left, BlockSize - inBlock);
      buffer.Slice(done, take).CopyTo(block.AsSpan(inBlock));
      blocks.Write(blockStart, block.AsSpan(0, (int)Math.Min(BlockSize, length - blockStart)));
      done += take;
    }
    _position += done;
  }

  private byte[] ReadBlock(long blockStart, out int got) {
    var block = new byte[BlockSize];
    var size = (int)Math.Min(BlockSize, length - blockStart);
    got = blocks.Read(blockStart, block.AsSpan(0, size));
    return block;
  }
}

/// <summary>
/// Block access that holds every write back, block by block, over the device it reads through: reads
/// see the held blocks, a block written as the device already holds it is not held at all, and only
/// <see cref="Commit"/> writes the held blocks onto the device, in the order they lie there. The held
/// blocks wait in a scratch file that is deleted when this is disposed, so an edit that writes a large
/// file holds no more memory than one that writes a small one.
/// </summary>
public sealed class StagedBlocks(IBlockAccess device) : IBlockAccess, IDisposable {
  private const int BlockSize = DeviceStream.BlockSize;
  private readonly SortedDictionary<long, (long Slot, int Length)> _held = [];
  private FileStream? _spool;
  private long _slots;

  private FileStream Spool => _spool ??= new FileStream(
    Path.Combine(Path.GetTempPath(), $"fb-archive-staged-{Guid.NewGuid():N}.bin"),
    FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None, BlockSize, FileOptions.DeleteOnClose);

  public int Read(long offset, Span<byte> buffer) {
    var n = device.Read(offset, buffer);
    var block = new byte[BlockSize];
    for (var at = offset - offset % BlockSize; at < offset + n; at += BlockSize) {
      if (!_held.TryGetValue(at, out var held)) continue;
      RandomAccess.Read(Spool.SafeFileHandle, block.AsSpan(0, held.Length), held.Slot * BlockSize);
      var from = Math.Max(at, offset);
      var to = Math.Min(at + held.Length, offset + n);
      if (to > from) block.AsSpan((int)(from - at), (int)(to - from)).CopyTo(buffer[(int)(from - offset)..]);
    }
    return n;
  }

  /// <summary>Takes whole blocks at block offsets (the device's last block may be short), as <see cref="DeviceStream"/> writes them.</summary>
  public void Write(long offset, ReadOnlySpan<byte> buffer) {
    if (offset % BlockSize != 0) throw new ArgumentException($"offset {offset} is not on a block", nameof(offset));
    var onDevice = new byte[BlockSize];
    for (var done = 0; done < buffer.Length; done += BlockSize) {
      var piece = buffer.Slice(done, Math.Min(BlockSize, buffer.Length - done));
      var at = offset + done;
      var got = device.Read(at, onDevice.AsSpan(0, piece.Length));
      if (got == piece.Length && piece.SequenceEqual(onDevice.AsSpan(0, piece.Length))) {
        _held.Remove(at); // its slot stays unused; the scratch file goes as a whole
        continue;
      }
      var slot = _held.TryGetValue(at, out var held) ? held.Slot : _slots++;
      RandomAccess.Write(Spool.SafeFileHandle, piece, slot * BlockSize);
      _held[at] = (slot, piece.Length);
    }
  }

  /// <summary>Nothing to flush while held; <see cref="Commit"/> is what writes.</summary>
  public void Flush() { }

  /// <summary>Writes every held block onto the device, neighbours together up to a mebibyte a write, and lets go of them.</summary>
  public void Commit() {
    const int Run = 256 * BlockSize;
    var run = new byte[Run];
    long start = -1;
    var used = 0;
    void Out() { if (used > 0) device.Write(start, run.AsSpan(0, used)); used = 0; }
    foreach (var (at, held) in _held) {
      if (used > 0 && (at != start + used || used + held.Length > Run || used % BlockSize != 0)) Out();
      if (used == 0) start = at;
      RandomAccess.Read(Spool.SafeFileHandle, run.AsSpan(used, held.Length), held.Slot * BlockSize);
      used += held.Length;
    }
    Out();
    _held.Clear();
  }

  public void Dispose() => _spool?.Dispose();
}
