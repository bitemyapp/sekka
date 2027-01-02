import hashlib, os, pathlib, stat, sys, tarfile
p = pathlib.Path(sys.argv[1])
root = p/'source'
expected = set()
with tarfile.open(p/'source.tar') as archive:
 for member in archive:
  if member.isdir(): continue
  expected.add(member.name)
  target = root/member.name
  mode = target.lstat().st_mode
  if member.issym():
   if not (stat.S_ISLNK(mode) and os.readlink(target)==member.linkname): raise RuntimeError('source symlink mismatch: '+member.name)
  else:
   if not (member.isfile() and stat.S_ISREG(mode)): raise RuntimeError('source file type mismatch: '+member.name)
   if bool(mode & stat.S_IXUSR)!=bool(member.mode & stat.S_IXUSR): raise RuntimeError('source executable mode mismatch: '+member.name)
   actual = hashlib.file_digest(target.open('rb'),'sha256').digest()
   if actual != hashlib.file_digest(archive.extractfile(member),'sha256').digest(): raise RuntimeError('source bytes mismatch: '+member.name)
actual_names = {str(path.relative_to(root)) for path in root.rglob('*') if path.is_symlink() or path.is_file()}
if actual_names != expected: raise RuntimeError(('source file list mismatch',actual_names-expected,expected-actual_names))
print(f'{len(expected)} source files/symlinks match immutable archive bytes, executable modes and symlink targets; no extra files')
