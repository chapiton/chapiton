# Problems to avoid

What users reported on [Audiobookshelf](https://github.com/advplyr/audiobookshelf/issues) (ABS) and
[ReadMeABook](https://github.com/kikootwo/ReadMeABook/issues) (RMAB), and what we do about it. A line is **done** only
when a test would fail if the problem came back.

| Reported | Rule here | State |
|---|---|---|
| Out of memory when adding one episode to a playlist ([ABS #5129](https://github.com/advplyr/audiobookshelf/issues/5129)) | Never load a whole object | **done** |
| Library and covers slow to load ([ABS #2073](https://github.com/advplyr/audiobookshelf/issues/2073)) | Lists use an index and leave heavy columns out | **done** |
| Collections take minutes to load ([ABS #3569](https://github.com/advplyr/audiobookshelf/issues/3569)) | Every list has pages | **done** |
| Server stopped by one failed operation ([ABS #3194](https://github.com/advplyr/audiobookshelf/issues/3194)) | A panic fails one request only | **done** for the database |
| Scan of several hours on a network share ([ABS #2509](https://github.com/advplyr/audiobookshelf/issues/2509)) | Path, size and date before opening a file | **done** |
| Crash when the system has no file watcher left ([ABS #3258](https://github.com/advplyr/audiobookshelf/issues/3258)) | Fall back to a regular scan and say so | **done** |
| A stuck download blocks the queue for ever ([ABS #4116](https://github.com/advplyr/audiobookshelf/issues/4116)) | Time limit and number of tries on every job | **done** |
| Two progress entries for one book ([ABS #3845](https://github.com/advplyr/audiobookshelf/issues/3845)) | A unique key on user and book | **done** |
| The same series created several times ([ABS #2106](https://github.com/advplyr/audiobookshelf/issues/2106)) | A unique key on the normalised name | **done** |
| Files damaged by writing their tags ([ABS #1085](https://github.com/advplyr/audiobookshelf/issues/1085), [RMAB #511](https://github.com/kikootwo/ReadMeABook/issues/511)) | No tag is ever written: what we know is in the database, and in a `metadata.json` beside the files | **done** |
| 22 ffmpeg merges at once instead of 2 ([RMAB #629](https://github.com/kikootwo/ReadMeABook/issues/629)) | One limit for the whole server | **done** |
| Books already owned downloaded again ([RMAB #287](https://github.com/kikootwo/ReadMeABook/issues/287), [#628](https://github.com/kikootwo/ReadMeABook/issues/628)) | One database, checked before the search, for every edition | **done** |
| The same dead release downloaded over and over ([RMAB #312](https://github.com/kikootwo/ReadMeABook/issues/312)) | Refused releases outlive the request | **done** |
| Discs of a book in the wrong order ([RMAB #331](https://github.com/kikootwo/ReadMeABook/issues/331)) | Order by disc, then by track | **done** |
| A book read while it is still being copied | Nothing is read before it was quiet for a minute | **done** |
| A disk that is not mounted empties the library | An empty or absent folder changes nothing, and is reported | **done** |
