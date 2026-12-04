;; A viewer that does what the first byte of the file says (an empty file has nothing to show):
;;   t  shows the rest of the file as text
;;   i  a picture: width and height are the next two 32-bit little-endian numbers, filled with the byte 127
;;   b  as i, but its pixels are one byte short
;;   z  a picture with a width of 0
;;   L  a text of as many letters a as the next 32-bit little-endian number says
;;   n  nothing to show (so does any other first byte)
;;   l  never finishes
;;   g  grows its memory a page at a time until it is refused, then traps
;;   x  traps
;; The answer is written at 2048 in the layout of option<output>: option tag at 0, output tag at 4, then for a text its
;; pointer at 8 and length at 12, for a picture its width at 8, height at 12, pixels pointer at 16 and length at 20.

;; Grows the memory, if it must, to hold `end` bytes; traps when that is refused.
(func $ensure (param $end i32)
  (local $have i32)
  (local.set $have (i32.shl (memory.size) (i32.const 16)))
  (if (i32.gt_u (local.get $end) (local.get $have))
    (then
      (if (i32.eq (memory.grow (i32.shr_u (i32.add (i32.sub (local.get $end) (local.get $have)) (i32.const 65535))
                                          (i32.const 16)))
                  (i32.const -1))
        (then unreachable)))))

(func $none (result i32)
  (i32.store8 (i32.const 2048) (i32.const 0))
  (i32.const 2048))

(func $text (param $ptr i32) (param $len i32) (result i32)
  (i32.store8 (i32.const 2048) (i32.const 1))
  (i32.store8 (i32.const 2052) (i32.const 0))
  (i32.store (i32.const 2056) (local.get $ptr))
  (i32.store (i32.const 2060) (local.get $len))
  (i32.const 2048))

(func $image (param $width i32) (param $height i32) (param $ptr i32) (param $len i32) (result i32)
  (i32.store8 (i32.const 2048) (i32.const 1))
  (i32.store8 (i32.const 2052) (i32.const 1))
  (i32.store (i32.const 2056) (local.get $width))
  (i32.store (i32.const 2060) (local.get $height))
  (i32.store (i32.const 2064) (local.get $ptr))
  (i32.store (i32.const 2068) (local.get $len))
  (i32.const 2048))

(func (export "view") (param $np i32) (param $nl i32) (param $dp i32) (param $dl i32) (result i32)
  (local $key i32) (local $width i32) (local $height i32) (local $bytes i32) (local $free i32)
  (if (i32.eqz (local.get $dl)) (then (return (call $none))))
  (local.set $key (i32.load8_u (local.get $dp)))
  ;; the first free byte after the file, where what is built goes
  (local.set $free (i32.and (i32.add (i32.add (local.get $dp) (local.get $dl)) (i32.const 15)) (i32.const -16)))

  (if (i32.eq (local.get $key) (i32.const 116))
    (then (return (call $text (i32.add (local.get $dp) (i32.const 1)) (i32.sub (local.get $dl) (i32.const 1))))))

  (if (i32.or (i32.eq (local.get $key) (i32.const 105)) (i32.eq (local.get $key) (i32.const 98)))
    (then
      (local.set $width (i32.load (i32.add (local.get $dp) (i32.const 1))))
      (local.set $height (i32.load (i32.add (local.get $dp) (i32.const 5))))
      (local.set $bytes (i32.shl (i32.mul (local.get $width) (local.get $height)) (i32.const 2)))
      (call $ensure (i32.add (local.get $free) (local.get $bytes)))
      (memory.fill (local.get $free) (i32.const 127) (local.get $bytes))
      (if (i32.eq (local.get $key) (i32.const 98))
        (then (local.set $bytes (i32.sub (local.get $bytes) (i32.const 1)))))
      (return (call $image (local.get $width) (local.get $height) (local.get $free) (local.get $bytes)))))

  (if (i32.eq (local.get $key) (i32.const 122))
    (then (return (call $image (i32.const 0) (i32.const 4) (local.get $free) (i32.const 0)))))

  (if (i32.eq (local.get $key) (i32.const 76))
    (then
      (local.set $bytes (i32.load (i32.add (local.get $dp) (i32.const 1))))
      (call $ensure (i32.add (local.get $free) (local.get $bytes)))
      (memory.fill (local.get $free) (i32.const 97) (local.get $bytes))
      (return (call $text (local.get $free) (local.get $bytes)))))

  (if (i32.eq (local.get $key) (i32.const 108))
    (then (loop $forever (br $forever))))

  (if (i32.eq (local.get $key) (i32.const 103))
    (then
      (loop $more
        (if (i32.ne (memory.grow (i32.const 1)) (i32.const -1)) (then (br $more))))
      unreachable))

  (if (i32.eq (local.get $key) (i32.const 120)) (then unreachable))

  (call $none))
