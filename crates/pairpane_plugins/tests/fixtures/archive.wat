;; An archive reader that does what the first byte of the archive says. `entries` keeps that byte and the archive (pointer and
;; length) in globals, and `read` answers by them, so one instance can be told apart from another:
;;   a  three entries: a.txt (5 bytes, with a time), d/ (a folder, declared with size 123) and d/b.txt (3 bytes, with a
;;      time before 1970). read(0) is "hello", read(1) is empty, read(2) is the archive without its first byte, any other
;;      index has nothing
;;   n  nothing (the plugin cannot read this archive)
;;   e  an empty listing
;;   m  20001 entries
;;   b  one file declared with 64 MiB and one byte
;;   u  four entries with names that a careless extractor would let out of its folder
;;   p  one file whose path is as many letters as the next 16-bit little-endian number says (0 is an empty path)
;;   s  one file declared with 5 bytes, whose read(0) gives 6
;;   l  never finishes in entries
;;   r  as a, but read(1) never finishes
;;   g  as a, but entries and every read grow the memory by 1 MiB (and trap when refused)
;;   x  as a, but read(0) traps
;;   z  as a, but read(1) has nothing
;;   o  as a, but read(0) asks for far more memory than it may have and carries on when that is refused, and read(1) traps
;;   k  as a, but every read answers with one byte: how many reads this instance has done (1 for the first)
;; Anything else, and an empty archive, has nothing. The answer is written at 2048 in the layout of option<list<_>>: the
;; option tag at 0, then the pointer at 4 and the length at 8. An entry is 40 bytes: path pointer at 0 and length at 4,
;; folder flag at 8, size at 16, the tag of the time at 24 and the time at 32. The entries of a listing are written at 1536.

(global $mode (mut i32) (i32.const 0))
(global $data (mut i32) (i32.const 0))
(global $length (mut i32) (i32.const 0))
(global $reads (mut i32) (i32.const 0))

(data (i32.const 1280) "a.txt")
(data (i32.const 1296) "d/")
(data (i32.const 1312) "d/b.txt")
(data (i32.const 1328) "hello")
(data (i32.const 1344) "abcdef")
(data (i32.const 1360) "../escape.txt")
(data (i32.const 1376) "/etc/passwd")
(data (i32.const 1392) "a/../../b")
(data (i32.const 1408) "C:\5cwin.txt")

(func $entry (param $at i32) (param $path i32) (param $len i32) (param $dir i32) (param $size i64) (param $has i32) (param $time i64)
  (i32.store (local.get $at) (local.get $path))
  (i32.store offset=4 (local.get $at) (local.get $len))
  (i32.store8 offset=8 (local.get $at) (local.get $dir))
  (i64.store offset=16 (local.get $at) (local.get $size))
  (i32.store8 offset=24 (local.get $at) (local.get $has))
  (i64.store offset=32 (local.get $at) (local.get $time)))

(func $nothing (result i32)
  (i32.store8 (i32.const 2048) (i32.const 0))
  (i32.const 2048))

(func $some (param $ptr i32) (param $count i32) (result i32)
  (i32.store8 (i32.const 2048) (i32.const 1))
  (i32.store (i32.const 2052) (local.get $ptr))
  (i32.store (i32.const 2056) (local.get $count))
  (i32.const 2048))

;; Grows the memory by 1 MiB; traps when that is refused.
(func $grow
  (if (i32.eq (memory.grow (i32.const 16)) (i32.const -1)) (then unreachable)))

(func $three (result i32)
  (call $entry (i32.const 1536) (i32.const 1280) (i32.const 5) (i32.const 0) (i64.const 5) (i32.const 1) (i64.const 1700000000000))
  (call $entry (i32.const 1576) (i32.const 1296) (i32.const 2) (i32.const 1) (i64.const 123) (i32.const 0) (i64.const 0))
  (call $entry (i32.const 1616) (i32.const 1312) (i32.const 7) (i32.const 0) (i64.const 3) (i32.const 1) (i64.const -1000))
  (call $some (i32.const 1536) (i32.const 3)))

(func $one (param $path i32) (param $len i32) (param $size i64) (result i32)
  (call $entry (i32.const 1536) (local.get $path) (local.get $len) (i32.const 0) (local.get $size) (i32.const 0) (i64.const 0))
  (call $some (i32.const 1536) (i32.const 1)))

(func $unsafe (result i32)
  (call $entry (i32.const 1536) (i32.const 1360) (i32.const 13) (i32.const 0) (i64.const 1) (i32.const 0) (i64.const 0))
  (call $entry (i32.const 1576) (i32.const 1376) (i32.const 11) (i32.const 0) (i64.const 1) (i32.const 0) (i64.const 0))
  (call $entry (i32.const 1616) (i32.const 1392) (i32.const 9) (i32.const 0) (i64.const 1) (i32.const 0) (i64.const 0))
  (call $entry (i32.const 1656) (i32.const 1408) (i32.const 10) (i32.const 0) (i64.const 1) (i32.const 0) (i64.const 0))
  (call $some (i32.const 1536) (i32.const 4)))

(func $many (result i32)
  (local $at i32) (local $i i32)
  (local.set $at (call $cabi_realloc (i32.const 0) (i32.const 0) (i32.const 8) (i32.const 800040)))
  (loop $next
    (call $entry (i32.add (local.get $at) (i32.mul (local.get $i) (i32.const 40)))
      (i32.const 1280) (i32.const 5) (i32.const 0) (i64.const 1) (i32.const 0) (i64.const 0))
    (local.set $i (i32.add (local.get $i) (i32.const 1)))
    (br_if $next (i32.lt_u (local.get $i) (i32.const 20001))))
  (call $some (local.get $at) (i32.const 20001)))

(func $lettered (result i32)
  (local $len i32) (local $at i32)
  (local.set $len (i32.load16_u (i32.add (global.get $data) (i32.const 1))))
  (local.set $at (call $cabi_realloc (i32.const 0) (i32.const 0) (i32.const 1) (local.get $len)))
  (memory.fill (local.get $at) (i32.const 97) (local.get $len))
  (call $one (local.get $at) (local.get $len) (i64.const 1)))

(func (export "entries") (param $np i32) (param $nl i32) (param $dp i32) (param $dl i32) (result i32)
  (if (i32.eqz (local.get $dl)) (then (return (call $nothing))))
  (global.set $data (local.get $dp))
  (global.set $length (local.get $dl))
  (global.set $mode (i32.load8_u (local.get $dp)))

  (if (i32.eq (global.get $mode) (i32.const 110)) (then (return (call $nothing))))
  (if (i32.eq (global.get $mode) (i32.const 101)) (then (return (call $some (i32.const 0) (i32.const 0)))))
  (if (i32.eq (global.get $mode) (i32.const 109)) (then (return (call $many))))
  (if (i32.eq (global.get $mode) (i32.const 98))
    (then (return (call $one (i32.const 1280) (i32.const 5) (i64.const 67108865)))))
  (if (i32.eq (global.get $mode) (i32.const 117)) (then (return (call $unsafe))))
  (if (i32.eq (global.get $mode) (i32.const 112)) (then (return (call $lettered))))
  (if (i32.eq (global.get $mode) (i32.const 115))
    (then (return (call $one (i32.const 1280) (i32.const 5) (i64.const 5)))))
  (if (i32.eq (global.get $mode) (i32.const 108)) (then (loop $forever (br $forever))))
  (if (i32.eq (global.get $mode) (i32.const 103)) (then (call $grow)))

  (if (i32.or (i32.or (i32.eq (global.get $mode) (i32.const 97)) (i32.eq (global.get $mode) (i32.const 114)))
      (i32.or (i32.or (i32.eq (global.get $mode) (i32.const 103)) (i32.eq (global.get $mode) (i32.const 120)))
              (i32.or (i32.or (i32.eq (global.get $mode) (i32.const 122)) (i32.eq (global.get $mode) (i32.const 107)))
                      (i32.eq (global.get $mode) (i32.const 111)))))
    (then (return (call $three))))

  (call $nothing))

(func (export "read") (param $index i32) (result i32)
  (global.set $reads (i32.add (global.get $reads) (i32.const 1)))

  (if (i32.eq (global.get $mode) (i32.const 115))
    (then (return (call $some (i32.const 1344) (i32.const 6)))))

  (if (i32.eq (global.get $mode) (i32.const 107))
    (then
      (i32.store8 (i32.const 2100) (global.get $reads))
      (return (call $some (i32.const 2100) (i32.const 1)))))

  (if (i32.eq (global.get $mode) (i32.const 103))
    (then (call $grow) (return (call $some (i32.const 1328) (i32.const 0)))))

  (if (i32.eq (global.get $mode) (i32.const 111))
    (then
      (if (i32.eqz (local.get $index))
        (then (drop (memory.grow (i32.const 60000))) (return (call $some (i32.const 1328) (i32.const 5)))))
      (if (i32.eq (local.get $index) (i32.const 1)) (then unreachable))))

  (if (i32.and (i32.eq (global.get $mode) (i32.const 120)) (i32.eqz (local.get $index))) (then unreachable))
  (if (i32.and (i32.eq (global.get $mode) (i32.const 114)) (i32.eq (local.get $index) (i32.const 1)))
    (then (loop $forever (br $forever))))
  (if (i32.and (i32.eq (global.get $mode) (i32.const 122)) (i32.eq (local.get $index) (i32.const 1)))
    (then (return (call $nothing))))

  (if (i32.eqz (local.get $index)) (then (return (call $some (i32.const 1328) (i32.const 5)))))
  (if (i32.eq (local.get $index) (i32.const 1)) (then (return (call $some (i32.const 1328) (i32.const 0)))))
  (if (i32.eq (local.get $index) (i32.const 2))
    (then (return (call $some (i32.add (global.get $data) (i32.const 1)) (i32.sub (global.get $length) (i32.const 1))))))

  (call $nothing))
