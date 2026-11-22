;;; strings.el --- fns.c strings: compare, convert, search, base64, digests, value<  -*- lexical-binding: t -*-

;; string-distance
(list (string-distance "kitten" "sitting") (string-distance "" "") (string-distance "abc" "") (string-distance "" "abc") (string-distance "abc" "abc") (string-distance "flaw" "lawn") (string-distance "héllo" "hello") (string-distance "héllo" "hello" t) (string-distance "日本" "日本語") (string-distance "a" "日") (string-distance "\377" "\377") (string-distance "\377" (string-to-multibyte "\377")))
(condition-case e (string-distance 'a "b") (error e))

;; compare-strings
(list (compare-strings "abc" nil nil "abc" nil nil) (compare-strings "abc" nil nil "abd" nil nil) (compare-strings "abd" nil nil "abc" nil nil) (compare-strings "ab" nil nil "abc" nil nil) (compare-strings "abc" nil nil "ab" nil nil) (compare-strings "ABC" nil nil "abc" nil nil t) (compare-strings "ABC" nil nil "abc" nil nil) (compare-strings "abc" 1 nil "bc" nil nil) (compare-strings "abcdef" 1 3 "xbcx" 1 3) (compare-strings "abc" nil 100 "abc" nil 100) (compare-strings "abc" -2 nil "bc" nil nil) (compare-strings "" nil nil "" nil nil) (compare-strings "a" nil nil "" nil nil) (compare-strings "é" nil nil "e" nil nil) (compare-strings "aé" nil nil "aé" nil nil) (compare-strings "\377" nil nil "é" nil nil) (compare-strings "xyz" nil nil "xYz" nil nil t) (compare-strings "xyz" nil nil "xYz" nil nil))
(condition-case e (compare-strings "abc" 5 nil "abc" nil nil) (error e))
(condition-case e (compare-strings "abc" nil nil "abc" 2 1) (error e))
(condition-case e (compare-strings 1 nil nil "abc" nil nil) (error e))
(condition-case e (compare-strings "abc" 'x nil "abc" nil nil) (error e))

;; string-version-lessp
(list (string-version-lessp "foo2.png" "foo12.png") (string-version-lessp "foo12.png" "foo2.png") (string-version-lessp "a" "a") (string-version-lessp "" "a") (string-version-lessp "a" "") (string-version-lessp "1.0" "1.0.1") (string-version-lessp "foo-1.2.tar.gz" "foo-1.10.tar.gz") (string-version-lessp "foo-1.10.tar.gz" "foo-1.2.tar.gz") (string-version-lessp "a~" "a") (string-version-lessp "." "..") (string-version-lessp ".." ".a") (string-version-lessp ".a" "a") (string-version-lessp "b" ".z") (string-version-lessp "abc10" "abc9") (string-version-lessp "abc010" "abc10") (string-version-lessp "abc10" "abc010") (string-version-lessp 'foo2 'foo10) (string-version-lessp "x.txt" "x.txt~") (string-version-lessp "a.b" "a.c") (string-version-lessp "1.txt" "1a.txt") (string-version-lessp "é" "e") (string-version-lessp "a 1" "a-1"))
(sort (list "foo12.png" "foo2.png" "foo1.png" "bar" "foo10.png" "foo2a.png" "Foo3.png" "foo2.png~" ".hidden" "..") #'string-version-lessp)
(condition-case e (string-version-lessp 1 "a") (error e))

;; string-collate-* (the C locale and this platform's UTF-8 locales collate by code point)
(list (string-collate-lessp "a" "b") (string-collate-lessp "b" "a") (string-collate-lessp "a" "a") (string-collate-equalp "a" "a") (string-collate-equalp "a" "A") (string-collate-equalp "a" "A" nil t) (string-collate-lessp "A" "a" nil t) (string-collate-lessp 'a 'b) (string-collate-lessp "abc" "abcd") (string-collate-lessp "" "a") (string-collate-lessp "B" "a") (string-collate-lessp "a" "b" "C") (string-collate-equalp "a" "A" "POSIX" t) (string-collate-lessp "1 2" "12"))
(condition-case e (string-collate-lessp "a" "b" 'bad) (error e))
(condition-case e (string-collate-lessp 1 "b") (error e))

;; multibyte / unibyte conversions
(let ((s "abc")) (list (eq (string-make-multibyte s) s) (eq (string-to-multibyte s) s) (eq (string-as-multibyte s) s) (eq (string-to-unibyte s) s) (eq (string-make-unibyte s) s) (eq (string-as-unibyte s) s) (multibyte-string-p (string-to-multibyte s)) (multibyte-string-p (string-as-multibyte s)) (multibyte-string-p (string-make-multibyte s))))
(let ((s "\377\376")) (list (multibyte-string-p s) (string-to-multibyte s) (multibyte-string-p (string-to-multibyte s)) (length (string-to-multibyte s)) (string-bytes (string-to-multibyte s)) (string-make-multibyte s) (string-as-multibyte s) (length (string-as-multibyte s)) (aref (string-to-multibyte s) 0) (aref (string-as-multibyte s) 1) (aref (string-make-multibyte s) 1)))
(let ((s (string-to-multibyte "\303\251"))) (list (length s) (string-bytes s) (string-as-unibyte s) (string-to-unibyte s) (string-make-unibyte s) (equal (string-as-unibyte s) "\303\251") (multibyte-string-p (string-as-unibyte s))))
(let ((s (string-as-multibyte "\303\251"))) (list (length s) (string-bytes s) (aref s 0) (string-as-unibyte s) (string-make-unibyte s) (condition-case e (string-to-unibyte s) (error e))))
(let ((s (string-as-multibyte "a\303b\251\377"))) (list (length s) (string-bytes s) (aref s 1) (aref s 3) (aref s 4) (string-to-unibyte s) (string-as-unibyte s) (equal (string-as-unibyte s) "a\303b\251\377")))
(let ((s (string-as-multibyte "\340\270\201\360\237\246\200\370\210\200\200\200\300\200"))) (list (length s) (string-bytes s) (aref s 0) (aref s 1) (aref s 2) (aref s 3) (aref s 4) (aref s 5)))
(list (string-make-unibyte "héllo") (string-make-unibyte "日本") (string-to-unibyte "abc") (condition-case e (string-to-unibyte "é") (error e)) (condition-case e (string-to-unibyte "aé") (error e)) (string-as-unibyte "é") (equal (string-as-unibyte "é") "\303\251") (multibyte-string-p (string-as-unibyte "é")) (string-as-unibyte "abc"))
(list (string-to-multibyte "") (string-make-multibyte "") (string-as-multibyte "") (multibyte-string-p (string-to-multibyte "")) (multibyte-string-p (string-as-multibyte "")) (multibyte-string-p (string-make-multibyte "")) (multibyte-string-p (string-make-multibyte "\377")) (length (string-make-multibyte "\377")))
(condition-case e (string-to-multibyte 'a) (error e))
(condition-case e (string-as-unibyte 1) (error e))
(condition-case e (string-make-unibyte nil) (error e))

;; clear-string
(let ((s (copy-sequence "héllo"))) (list (clear-string s) (length s) (string-bytes s) (multibyte-string-p s) (aref s 0) (aref s 5)))
(let ((s (copy-sequence "abc"))) (clear-string s) (list (length s) (aref s 2) (multibyte-string-p s)))
(let ((s (copy-sequence ""))) (clear-string s) (list s (multibyte-string-p s)))
(let ((s (string-to-multibyte ""))) (clear-string s) (list s (multibyte-string-p s)))
(condition-case e (clear-string 'a) (error e))

;; value<
(list (value< 1 2) (value< 2 1) (value< 1 1) (value< 1 1.5) (value< 1.5 1) (value< 1.0 1) (value< 1 1.0) (value< (expt 2 100) 1) (value< 1 (expt 2 100)) (value< (expt 2 100) (expt 2 101)) (value< (expt 2 100) 1.0e+INF) (value< -1.0e+INF (- (expt 2 100))) (value< 0.0e+NaN 1) (value< 1 0.0e+NaN) (value< 0.0e+NaN (expt 2 100)) (value< (expt 2 100) 0.0e+NaN) (value< (expt 2 64) 18446744073709551616.0) (value< 18446744073709551616.0 (1+ (expt 2 64))))
(list (value< "a" "b") (value< "b" "a") (value< "a" "a") (value< "a" "ab") (value< 'a 'b) (value< 'b 'a) (value< nil 'a) (value< 'é 'e) (value< "é" "f") (value< "\377" "é") (value< "é" "\377") (value< "abc" "abd") (value< "" "a") (value< 'nil 'nil))
(list (value< '(1 2) '(1 3)) (value< '(1 3) '(1 2)) (value< '(1 2) '(1 2 3)) (value< '(1 2 3) '(1 2)) (value< nil '(1)) (value< '(1) nil) (value< '(1 (2 3)) '(1 (2 4))) (value< '(a . b) '(a . c)) (value< '(a b . c) '(a b)) (value< '((1) 2) '((1) 2)) (value< '(1 . 2) '(1 . 3)) (value< '(1 . 3) '(1 . 2)))
(list (value< [1 2] [1 3]) (value< [1 2] [1 2 3]) (value< [1 2 3] [1 2]) (value< [] [1]) (value< [1] []) (value< (record 'a 1) (record 'a 2)) (value< (record 'a 1 2) (record 'a 1)) (value< [1 "a"] [1 "b"]) (value< [[1]] [[2]]))
(list (value< (make-hash-table) (make-hash-table)) (value< (symbol-function 'car) (symbol-function 'cdr)) (value< #'(lambda () 1) #'(lambda () 2)) (value< (obarray-make) (obarray-make)))
(condition-case e (value< 'a "a") (error e))
(condition-case e (value< 1 "a") (error e))
(condition-case e (value< '(1) [1]) (error e))
(condition-case e (value< [1] (record 'a)) (error e))
(condition-case e (value< "a" 'a) (error e))
(condition-case e (value< nil 1) (error e))
(condition-case e (value< (make-hash-table) [1]) (error e))
(condition-case e (value< '(1 2) '(1 . 2)) (error e))
(condition-case e (value< '(1 . 2) '(1 2)) (error e))
(list (sort (list 3 1 2) #'value<) (sort (list "b" "a" "c") #'value<) (sort (list '(1 2) '(1 1) '(0 9)) #'value<) (sort (list 2.5 1 3 (expt 2 70) -1.0e+INF) #'value<))
(let ((a nil) (b nil) (i 0)) (while (< i 250) (setq a (list a) b (list b) i (1+ i))) (condition-case e (value< a b) (error e)))
(let ((a nil) (b nil) (i 0)) (while (< i 150) (setq a (list a) b (list b) i (1+ i))) (value< a b))
(let ((c (list 1 2))) (setcdr (cdr c) c) (condition-case e (value< '(1 2 3) c) (error e)))

;; widgets
(let ((w (list 'my-widget :a 1 :b 2))) (list (widget-get w :a) (widget-get w :b) (widget-get w :c) (widget-put w :c 3) (widget-get w :c) (widget-put w :a 10) w))
(progn (put 'strings-parent 'widget-type (list nil :inherited 42 :fn #'(lambda (w x) (list (car w) x)))) (let ((w (list 'strings-parent :own 1))) (list (widget-get w :own) (widget-get w :inherited) (widget-get w :missing) (widget-apply w :fn 7) (widget-get nil :x))))
(condition-case e (widget-get 'sym :a) (error e))
(condition-case e (widget-put nil :a 1) (error e))
(condition-case e (widget-get '(parent . 5) :a) (error e))
(condition-case e (widget-apply '(parent) :missing) (error e))

;; base64
(list (base64-encode-string "") (base64-encode-string "f") (base64-encode-string "fo") (base64-encode-string "foo") (base64-encode-string "foob") (base64-encode-string "fooba") (base64-encode-string "foobar") (base64-encode-string "\377\376\375") (base64url-encode-string "\377\376\375") (base64url-encode-string "\377\376\375" t) (base64url-encode-string "f") (base64url-encode-string "fo" t) (base64url-encode-string "foo" t))
(base64-encode-string (make-string 100 ?a))
(base64-encode-string (make-string 100 ?a) t)
(base64-encode-string (make-string 57 ?x))
(base64-encode-string (make-string 58 ?x))
(list (base64-encode-string (string-to-multibyte "\377")) (base64-encode-string (string-to-multibyte "a\377b")) (condition-case e (base64-encode-string "é") (error e)) (condition-case e (base64-encode-string 'a) (error e)))
(list (base64-decode-string "") (base64-decode-string "Zg==") (base64-decode-string "Zm8=") (base64-decode-string "Zm9v") (base64-decode-string "Zm9vYg==") (base64-decode-string "Zm9vYmE=") (base64-decode-string "Zm9vYmFy") (base64-decode-string "Zm9v\nYmFy") (base64-decode-string "Zm9v YmFy") (base64-decode-string "//79") (base64-decode-string "__79" t) (base64-decode-string "Zg" t) (base64-decode-string "Zm8" t) (base64-decode-string "Zg==" t))
(list (condition-case e (base64-decode-string "Zg") (error e)) (condition-case e (base64-decode-string "Zm8") (error e)) (condition-case e (base64-decode-string "Z!g==") (error e)) (base64-decode-string "Z!g==" nil t) (condition-case e (base64-decode-string "__79") (error e)) (condition-case e (base64-decode-string "//79" t) (error e)) (condition-case e (base64-decode-string "Zg=") (error e)) (condition-case e (base64-decode-string "Zg=x") (error e)) (condition-case e (base64-decode-string "=") (error e)) (condition-case e (base64-decode-string "Zm9v=") (error e)) (base64-decode-string "Zm9vYg==Zm9v") (base64-decode-string "Zg" nil t) (base64-decode-string "Z" nil t))
(list (multibyte-string-p (base64-decode-string "Zm9v")) (multibyte-string-p (base64-encode-string "foo")) (equal (base64-decode-string (base64-encode-string "\0\1\2\377")) "\0\1\2\377"))
(let ((s (make-string 300 ?z))) (list (equal (base64-decode-string (base64-encode-string s)) s) (length (base64-encode-string s)) (length (base64-encode-string s t))))
(condition-case e (base64-decode-string 1) (error e))

;; secure-hash / md5
(list (secure-hash-algorithms) (md5 "") (md5 "abc") (secure-hash 'md5 "abc") (secure-hash 'sha1 "abc") (secure-hash 'sha224 "abc") (secure-hash 'sha256 "abc") (secure-hash 'sha384 "abc") (secure-hash 'sha512 "abc"))
(list (md5 "The quick brown fox jumps over the lazy dog") (secure-hash 'sha1 "") (secure-hash 'sha256 (make-string 1000 ?a)) (secure-hash 'sha256 "abc" 1) (secure-hash 'sha256 "abc" 1 2) (secure-hash 'sha256 "abc" nil 2) (secure-hash 'sha256 "abc" -2) (secure-hash 'md5 "abc" 0 3) (secure-hash 'sha512 (make-string 200 ?b)))
(list (secure-hash 'sha256 "héllo") (md5 "héllo") (secure-hash 'sha1 "日本語") (md5 "héllo" nil nil 'utf-8) (md5 "héllo" nil nil 'raw-text) (md5 (string-as-unibyte "héllo")) (md5 "\377\376") (md5 (string-to-multibyte "\377\376")) (secure-hash 'sha256 "héllo" 1 3) (secure-hash 'sha256 "héllo" 0 1))
(list (secure-hash 'md5 "abc" nil nil t) (length (secure-hash 'md5 "abc" nil nil t)) (multibyte-string-p (secure-hash 'sha1 "abc" nil nil t)) (equal (secure-hash 'sha1 "abc" nil nil t) (base64-decode-string "qZk+NkcGgWq6PiVxeFDCbJzQ2J0=")) (equal (secure-hash 'sha256 "abc" nil nil t) (base64-decode-string "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=")))
(condition-case e (secure-hash 'foo "abc") (error e))
(condition-case e (secure-hash "md5" "abc") (error e))
(condition-case e (md5 "abc" 10) (error e))
(condition-case e (md5 "abc" nil nil 'no-such-coding) (error e))
(list (md5 "abc" nil nil 'no-such-coding t) (md5 "abc" nil nil nil t))
(condition-case e (md5 123) (error e))

;; string-search
(list (string-search "b" "abc") (string-search "bc" "abc") (string-search "" "abc") (string-search "" "") (string-search "a" "") (string-search "d" "abc") (string-search "abcd" "abc") (string-search "b" "abcb" 2) (string-search "b" "abcb" 4) (string-search "" "abc" 3) (string-search "é" "aéb") (string-search "b" "aéb") (string-search "é" "abc") (string-search "\377" (string-to-multibyte "a\377b")) (string-search (string-to-multibyte "\377") "a\377b") (string-search "\377" "a\377b") (string-search (string-to-multibyte "\377") (string-to-multibyte "a\377b")) (string-search "é" "a\303\251b") (string-search "a" "aaa" 1) (string-search "日本" "日本語") (string-search "語" "日本語") (string-search "x" "日本語x" 2) (string-search (string-to-multibyte "a") "a\377b") (string-search "ab" (string-to-multibyte "\377ab")))
(condition-case e (string-search "b" "abc" 4) (error e))
(condition-case e (string-search "b" "abc" -1) (error e))
(condition-case e (string-search "b" "abc" 1.0) (error e))
(condition-case e (string-search 'b "abc") (error e))

;; object-intervals
(list (object-intervals "abc") (object-intervals #("abc" 0 1 (face bold))) (object-intervals #("abcd" 1 3 (x 1))) (object-intervals #("abcd" 0 1 (a 1) 2 3 (b 2))) (object-intervals #("ab" 0 2 (k v))) (object-intervals (copy-sequence #("abc" 1 2 (p q)))) (object-intervals #("abc" 0 1 (a 1) 1 2 (a 1))))
(condition-case e (object-intervals 1) (error e))
(condition-case e (object-intervals 'sym) (error e))

;; character.c
(list (unibyte-char-to-multibyte ?a) (unibyte-char-to-multibyte 128) (unibyte-char-to-multibyte 255) (unibyte-char-to-multibyte 0) (multibyte-char-to-unibyte ?a) (multibyte-char-to-unibyte 255) (multibyte-char-to-unibyte 4194303) (multibyte-char-to-unibyte 4194176) (multibyte-char-to-unibyte 256) (multibyte-char-to-unibyte ?é) (multibyte-char-to-unibyte 4194175))
(condition-case e (unibyte-char-to-multibyte 256) (error e))
(condition-case e (unibyte-char-to-multibyte -1) (error e))
(condition-case e (multibyte-char-to-unibyte -1) (error e))
(condition-case e (multibyte-char-to-unibyte "a") (error e))
(list (char-resolve-modifiers ?a) (char-resolve-modifiers (logior ?a (ash 1 25))) (char-resolve-modifiers (logior ?A (ash 1 25))) (char-resolve-modifiers (logior ?a (ash 1 26))) (char-resolve-modifiers (logior ?A (ash 1 26))) (char-resolve-modifiers (logior ?\s (ash 1 26))) (char-resolve-modifiers (logior ?? (ash 1 26))) (char-resolve-modifiers (logior ?@ (ash 1 26))) (char-resolve-modifiers (logior ?1 (ash 1 26))) (char-resolve-modifiers (logior ?a (ash 1 27))) (char-resolve-modifiers (logior ?é (ash 1 25))) (char-resolve-modifiers (logior 1 (ash 1 25))) (char-resolve-modifiers (logior ?a (ash 1 25) (ash 1 26))) (char-resolve-modifiers (logior ?\[ (ash 1 26))) (char-resolve-modifiers (logior ?_ (ash 1 26))) (char-resolve-modifiers -1))
(condition-case e (char-resolve-modifiers 1.0) (error e))

;; alloc.c, print.c, lread.c leftovers
(let ((bc (make-byte-code '(x) "\300\207" [1] 2))) (list (byte-code-function-p bc) (closurep bc) (interpreted-function-p bc) (aref bc 0) (aref bc 1) (aref bc 2) (aref bc 3) (length bc) (type-of bc) (cl-type-of bc) (functionp bc)))
(let ((bc (make-byte-code 257 "\300\207" [1] 2 "doc" nil))) (list (aref bc 4) (aref bc 5) (length bc) (func-arity bc)))
(condition-case e (make-byte-code "x" "\300\207" [1] 2) (error e))
(condition-case e (make-byte-code '(x) "é" [1] 2) (error e))
(condition-case e (make-byte-code '(x) "\300\207" '(1) 2) (error e))
(condition-case e (make-byte-code '(x) "\300\207" [1] -1) (error e))
(condition-case e (make-byte-code '(x) "\300\207" [1] 1.5) (error e))
(let* ((proto (make-byte-code '(x) "\300\207" [a b c] 2)) (c1 (make-closure proto 1 2))) (list (aref c1 2) (aref proto 2) (eq (aref c1 1) (aref proto 1)) (aref (make-closure proto) 2) (aref (make-closure proto 1 2 3) 2) (eq c1 proto) (length c1) (byte-code-function-p c1)))
(condition-case e (make-closure (make-byte-code '(x) "\300\207" [a] 2) 1 2) (error e))
(condition-case e (make-closure '(lambda (x) x) 1) (error e))
(list (garbage-collect-maybe 0) (condition-case e (garbage-collect-maybe -1) (error e)) (condition-case e (garbage-collect-maybe 1.0) (error e)))
(length (memory-use-counts))
(list (write-char ?a) (write-char ?é) (write-char ?\n) (flush-standard-output))
(condition-case e (write-char "a") (error e))
(condition-case e (write-char -1) (error e))
(let ((o (obarray-make))) (intern "strings-x" o) (intern "strings-y" o) (list (intern-soft "strings-x" o) (obarray-clear o) (intern-soft "strings-x" o) (intern-soft "strings-y" o) (progn (intern "strings-z" o) (intern-soft "strings-z" o))))
(condition-case e (obarray-clear [1 2]) (error e))
(let ((load-suffixes '(".elc" ".el")) (load-file-rep-suffixes '("" ".gz"))) (get-load-suffixes))
(let ((load-suffixes nil)) (get-load-suffixes))
(let ((load-suffixes '(".el")) (load-file-rep-suffixes '(""))) (get-load-suffixes))
