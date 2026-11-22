;;; buffers.el --- buffer.c: creation, naming, the buffer list, current buffer, modification flags, killing  -*- lexical-binding: t -*-

;; Every form that switches buffers restores the current buffer: the
;; oracle driver reads the next form from the current buffer.
;; Buffers named with a leading space have undo disabled, so they need no
;; `undo-auto--undoable-change'; the others define it as a no-op here so
;; that both sides run the same hook (in GNU Emacs it comes from simple.el).
(defalias 'undo-auto--undoable-change #'(lambda () nil))
(defalias 'uniquify--rename-buffer-advice #'(lambda (_name _unique) nil))
;; `kill-buffer-hook' and `fundamental-mode' come from Lisp files too.
(defvar kill-buffer-hook nil)
(defalias 'fundamental-mode #'(lambda () nil))

;; the driver's buffer
(buffer-name)
(bufferp (current-buffer))
(buffer-live-p (current-buffer))
(list (bufferp nil) (bufferp "x") (bufferp 'x) (buffer-live-p "x") (buffer-live-p nil))
(type-of (current-buffer))
(cl-type-of (current-buffer))
(prin1-to-string (current-buffer))
(format "%s|%S" (current-buffer) (current-buffer))
(equal (current-buffer) (current-buffer))
(eq (current-buffer) (get-buffer " *temp*"))
(eq (get-buffer (current-buffer)) (current-buffer))
(condition-case e (get-buffer 'x) (error e))
(condition-case e (get-buffer 1) (error e))
(get-buffer "no such buffer")
(buffer-modified-p)
(list (point-min) (buffer-size) (= (point-max) (1+ (buffer-size))))
buffer-undo-list
enable-multibyte-characters
(buffer-local-value 'enable-multibyte-characters (current-buffer))
(buffer-file-name)
(buffer-base-buffer)
(stringp default-directory)
(eq (aref default-directory (1- (length default-directory))) ?/)

;; creation, lookup, names
(save-current-buffer (let ((b (get-buffer-create "b1"))) (list (bufferp b) (buffer-name b) (buffer-live-p b) (eq b (get-buffer "b1")) (eq b (get-buffer-create "b1")) (eq b (get-buffer b)) (buffer-last-name b) (buffer-file-name b) (buffer-base-buffer b) (buffer-modified-p b) (buffer-modified-tick b) (buffer-chars-modified-tick b) (buffer-size b) (buffer-local-value 'buffer-undo-list b))))
(save-current-buffer (let ((b (get-buffer-create " hidden1"))) (list (buffer-name b) (buffer-local-value 'buffer-undo-list b) (memq b (buffer-list)) (null (null (memq (get-buffer "b1") (buffer-list)))))))
(condition-case e (get-buffer-create "") (error e))
(condition-case e (get-buffer-create 'sym) (error e))
(condition-case e (get-buffer-create nil) (error e))
(let ((b (get-buffer-create "b1"))) (list (buffer-name b) (prin1-to-string b) (format "%s" b)))
(generate-new-buffer-name "b1")
(generate-new-buffer-name "b1" "b1<2>")
(generate-new-buffer-name "nonexistent")
(save-current-buffer (let ((b2 (get-buffer-create "b1<2>"))) (list (generate-new-buffer-name "b1") (generate-new-buffer-name "b1" "b1<3>") (buffer-name b2))))
(condition-case e (generate-new-buffer-name 'x) (error e))
(mapcar #'(lambda (b) (buffer-name b)) (list (get-buffer "b1") (get-buffer "b1<2>")))
(let ((names (mapcar #'buffer-name (buffer-list)))) (list (null (null (member "b1" names))) (null (null (member " hidden1" names))) (null (null (member " *temp*" names)))))
(save-current-buffer (set-buffer "b1") (list (buffer-name) (current-buffer)))
(save-current-buffer (set-buffer (get-buffer "b1")) (buffer-name))
(condition-case e (set-buffer "no such buffer") (error e))
(condition-case e (set-buffer 'x) (error e))
(condition-case e (set-buffer nil) (error e))
(buffer-name)

;; set-buffer, save-current-buffer, save-excursion
(save-current-buffer (set-buffer "b1") (buffer-name))
(let ((before (current-buffer))) (list (save-current-buffer (set-buffer "b1") 1) (eq before (current-buffer))))
(let ((before (current-buffer))) (condition-case e (save-current-buffer (set-buffer "b1") (signal 'error '("boom"))) (error (list e (eq before (current-buffer))))))
(let ((before (current-buffer))) (catch 'tag (save-current-buffer (set-buffer "b1") (throw 'tag 1))) (eq before (current-buffer)))
(save-current-buffer (set-buffer "b1") (erase-buffer) (insert "hello world") (list (point) (save-excursion (goto-char 3) (list (point) (buffer-name))) (point) (save-excursion (set-buffer (get-buffer " hidden1")) (buffer-name)) (buffer-name)))
(save-current-buffer (set-buffer "b1") (goto-char 1) (list (save-excursion (insert "X") (point)) (point) (buffer-string)))
(save-current-buffer (set-buffer "b1") (goto-char 5) (list (save-excursion (goto-char 1) (insert "Y") (point)) (point) (buffer-string)))
(save-current-buffer (set-buffer "b1") (goto-char 5) (list (save-excursion (goto-char 1) (delete-region 1 3) (point)) (point) (buffer-string)))
(save-current-buffer (set-buffer "b1") (goto-char 3) (list (save-excursion (delete-region 2 6) (point)) (point) (buffer-string)))
(save-current-buffer (set-buffer "b1") (erase-buffer) (list (buffer-string) (point) (point-min) (point-max) (buffer-size)))

;; modification flags and ticks
(save-current-buffer (set-buffer "b1") (erase-buffer) (set-buffer-modified-p nil) (list (buffer-modified-p) (progn (insert "abc") (buffer-modified-p)) (set-buffer-modified-p nil) (buffer-modified-p) (set-buffer-modified-p t) (buffer-modified-p) (restore-buffer-modified-p nil) (buffer-modified-p) (restore-buffer-modified-p 'autosaved) (buffer-modified-p) (set-buffer-modified-p 'autosaved) (buffer-modified-p) (restore-buffer-modified-p t) (buffer-modified-p)))
(save-current-buffer (set-buffer "b1") (erase-buffer) (let ((t0 (buffer-modified-tick)) (c0 (buffer-chars-modified-tick))) (insert "a") (insert "bc") (insert "defg") (list (- (buffer-modified-tick) t0) (- (buffer-chars-modified-tick) c0) (= (buffer-modified-tick) (buffer-chars-modified-tick)) (progn (set-buffer-modified-p nil) (- (buffer-modified-tick) t0)) (progn (set-buffer-modified-p t) (- (buffer-modified-tick) t0)) (progn (set-buffer-modified-p t) (- (buffer-modified-tick) t0)))))
(save-current-buffer (set-buffer "b1") (internal--set-buffer-modified-tick 1000) (list (buffer-modified-tick) (progn (internal--set-buffer-modified-tick 5 (current-buffer)) (buffer-modified-tick (current-buffer)))))
(condition-case e (internal--set-buffer-modified-tick 'x) (error e))
(condition-case e (buffer-modified-tick 'x) (error e))
(condition-case e (buffer-modified-p "b1") (error e))
(condition-case e (buffer-name 'x) (error e))
(condition-case e (buffer-size "b1") (error e))
(condition-case e (buffer-size 'x) (error e))

;; buffer-local per-buffer variables
(save-current-buffer (set-buffer "b1") (list buffer-read-only (setq buffer-read-only t) buffer-read-only (buffer-local-value 'buffer-read-only (current-buffer)) (local-variable-p 'buffer-read-only) (local-variable-if-set-p 'buffer-read-only) (progn (setq buffer-read-only nil) buffer-read-only)))
(save-current-buffer (set-buffer "b1") (list fill-column (local-variable-p 'fill-column) (setq fill-column 33) fill-column (local-variable-p 'fill-column) (default-value 'fill-column) (buffer-local-value 'fill-column (current-buffer)) (buffer-local-value 'fill-column (get-buffer " hidden1"))))
(list fill-column (local-variable-p 'fill-column) (local-variable-if-set-p 'fill-column) (local-variable-p 'fill-column (get-buffer "b1")))
(save-current-buffer (set-buffer "b1") (list (let ((fill-column 7)) (list fill-column (default-value 'fill-column))) fill-column (default-value 'fill-column)))
(list (let ((fill-column 9)) (list fill-column (default-value 'fill-column) (buffer-local-value 'fill-column (get-buffer "b1")))) fill-column (default-value 'fill-column))
(save-current-buffer (set-buffer " hidden1") (list (let ((buffer-undo-list nil)) (list buffer-undo-list (default-value 'buffer-undo-list))) buffer-undo-list (default-value 'buffer-undo-list)))
(save-current-buffer (set-buffer " hidden1") (list (set-default 'fill-column 71) fill-column (default-value 'fill-column) (buffer-local-value 'fill-column (get-buffer "b1")) (set-default 'fill-column 70) fill-column))
(condition-case e (setq fill-column 'x) (error e))
(condition-case e (setq major-mode "not a symbol") (error e))
(condition-case e (setq overwrite-mode 'bogus) (error e))
(condition-case e (setq scroll-up-aggressively 2.0) (error e))
(condition-case e (setq scroll-up-aggressively 'x) (error e))
(condition-case e (setq vertical-scroll-bar 'middle) (error e))
(condition-case e (setq enable-multibyte-characters nil) (error e))
(save-current-buffer (set-buffer "b1") (list (setq scroll-up-aggressively 0.5) scroll-up-aggressively (setq scroll-up-aggressively nil) (setq vertical-scroll-bar 'left) (setq overwrite-mode 'overwrite-mode-binary) (setq major-mode 'text-mode) major-mode (local-variable-p 'major-mode)))
;; simple.el makes `deactivate-mark' buffer-local in GNU Emacs; it is not loaded here.
(save-current-buffer (set-buffer "b1") (delq 'deactivate-mark (mapcar #'car (buffer-local-variables))))
(let ((vars (buffer-local-variables (get-buffer " hidden1")))) (list (assq 'buffer-undo-list vars) (assq 'enable-multibyte-characters vars) (assq 'fill-column vars) (assq 'buffer-read-only vars)))
(condition-case e (buffer-local-value 'fill-column 'x) (error e))
(condition-case e (buffer-local-value 'no-such-variable (current-buffer)) (error e))
(condition-case e (buffer-local-value 'car (current-buffer)) (error e))
(buffer-local-value 'most-positive-fixnum (current-buffer))
(save-current-buffer (set-buffer "b1") (list (local-variable-p 'buffer-undo-list) (local-variable-p 'enable-multibyte-characters) (local-variable-p 'tab-width) (local-variable-if-set-p 'tab-width) (local-variable-p 'load-path) (local-variable-if-set-p 'load-path) (local-variable-p 'xyzzy) (local-variable-if-set-p 'xyzzy)))
(condition-case e (local-variable-p 'fill-column 'x) (error e))
(condition-case e (local-variable-p "fill-column") (error e))
(save-current-buffer (set-buffer "b1") (list (boundp 'buffer-read-only) (boundp 'fill-column) (default-boundp 'fill-column) (special-variable-p 'fill-column) (symbol-value 'fill-column)))
(save-current-buffer (set-buffer "b1") (list (setq default-directory "/tmp/") default-directory (local-variable-p 'default-directory)))
(condition-case e (setq default-directory 5) (error e))
(save-current-buffer (set-buffer "b1") (list (setq buffer-file-name "/tmp/x") buffer-file-name (buffer-file-name) (buffer-file-name (current-buffer)) (setq buffer-file-name nil)))

;; renaming, buffer-list order, burying
(save-current-buffer (set-buffer (get-buffer-create "ren1")) (list (rename-buffer "ren2") (buffer-name) (buffer-last-name) (get-buffer "ren1") (eq (get-buffer "ren2") (current-buffer)) (rename-buffer "ren2") (condition-case e (rename-buffer "b1") (error e)) (rename-buffer "b1" t) (buffer-name) (rename-buffer "b1" 'unique) (buffer-name) (condition-case e (rename-buffer "") (error e)) (condition-case e (rename-buffer 'x) (error e))))
(let ((names (mapcar #'buffer-name (buffer-list)))) (nthcdr (- (length names) 4) names))
(let ((b (get-buffer "b1"))) (bury-buffer-internal b) (let ((l (buffer-list))) (eq (nth (1- (length l)) l) b)))
(condition-case e (bury-buffer-internal "b1") (error e))
(let ((b (get-buffer "b1<2>"))) (list (buffer-live-p b) (kill-buffer b) (buffer-live-p b) (buffer-name b) (buffer-last-name b) (kill-buffer b) (get-buffer "b1<2>") (prin1-to-string b) (format "%S" b) (memq b (buffer-list)) (buffer-size b) (buffer-modified-tick b)))
(condition-case e (kill-buffer "no such buffer") (error e))
(condition-case e (kill-buffer 'x) (error e))
(let ((b (get-buffer-create "k1"))) (save-current-buffer (set-buffer b) (insert "abc") (let ((m (point-marker))) (kill-buffer b) (list (buffer-live-p b) m (marker-buffer m) (marker-position m) (marker-last-position m) (eq b (current-buffer)) (buffer-live-p (current-buffer)) (null (null (memq b (buffer-list))))))))
(save-current-buffer (let ((b (get-buffer-create "k2"))) (set-buffer b) (let ((before (current-buffer))) (kill-buffer b) (list (eq before (current-buffer)) (buffer-live-p b) (buffer-live-p (current-buffer))))))

;; kill-buffer hooks and query functions
(let ((log nil)) (let ((b (get-buffer-create "k3"))) (let ((kill-buffer-query-functions (list #'(lambda () (setq log (cons (list 'query (buffer-name)) log)) t))) (kill-buffer-hook (list #'(lambda () (setq log (cons (list 'hook (buffer-name)) log)))))) (list (kill-buffer b) (buffer-live-p b) (nreverse log)))))
(let ((log nil)) (let ((b (get-buffer-create "k4"))) (let ((kill-buffer-query-functions (list #'(lambda () (setq log (cons 'q1 log)) nil) #'(lambda () (setq log (cons 'q2 log)) t)))) (list (kill-buffer b) (buffer-live-p b) (nreverse log) (kill-buffer b) (buffer-live-p b)))))
(let ((b (get-buffer-create " k5" t)) (log nil)) (let ((kill-buffer-query-functions (list #'(lambda () (setq log (cons 'asked log)) nil)))) (list (kill-buffer b) (buffer-live-p b) log)))
(let ((log nil) (b nil)) (let ((buffer-list-update-hook (list #'(lambda () (setq log (cons (buffer-name) log)))))) (setq b (get-buffer-create "k6")) (save-current-buffer (set-buffer b) (rename-buffer "k7")) (kill-buffer b) (nreverse log)))
(let ((log nil) (b nil)) (let ((buffer-list-update-hook (list #'(lambda () (setq log (cons 'ran log)))))) (setq b (get-buffer-create " k8" t)) (kill-buffer b) log))
(let ((b (get-buffer-create "k9"))) (let ((kill-buffer-hook (list #'(lambda () (kill-buffer (current-buffer)))))) (list (kill-buffer b) (buffer-live-p b))))

;; buffer-enable-undo, set-buffer-major-mode
(save-current-buffer (let ((b (get-buffer-create " undo1"))) (set-buffer b) (list buffer-undo-list (buffer-enable-undo) buffer-undo-list (buffer-enable-undo b) buffer-undo-list (progn (insert "a") buffer-undo-list))))
(condition-case e (buffer-enable-undo "no such buffer") (error e))
(save-current-buffer (let ((b (get-buffer-create "mm1")) (log nil)) (defalias 'my-test-mode #'(lambda () (setq log (cons (buffer-name) log)))) (list (default-value 'major-mode) (progn (set-default 'major-mode 'my-test-mode) (set-buffer-major-mode b)) log (set-default 'major-mode 'fundamental-mode) (set-buffer-major-mode b) log (condition-case e (set-buffer-major-mode 'x) (error e)))))
(let ((b (get-buffer-create "mm2"))) (kill-buffer b) (condition-case e (set-buffer-major-mode b) (error e)))

;; multibyteness
(save-current-buffer (let ((b (get-buffer-create " mb1"))) (set-buffer b) (insert "aé") (list enable-multibyte-characters (buffer-size) (position-bytes 3) (set-buffer-multibyte nil) enable-multibyte-characters (buffer-size) (buffer-string) (position-bytes 3) (point) (set-buffer-multibyte t) (buffer-size) (buffer-string) (point) (set-buffer-multibyte t) (set-buffer-multibyte 'to-be-safe) enable-multibyte-characters)))
(save-current-buffer (let ((b (get-buffer-create " mb2"))) (set-buffer b) (set-buffer-multibyte nil) (insert "a\300\200b") (list (buffer-size) (buffer-string) (multibyte-string-p (buffer-string)) (char-after 2) (set-buffer-multibyte t) (buffer-size) (char-after 2) (char-after 3) (buffer-string) (position-bytes 4) (set-buffer-multibyte nil) (buffer-size) (char-after 2))))
(save-current-buffer (let ((b (get-buffer-create " mb3"))) (set-buffer b) (insert "x") (let ((m (copy-marker 2))) (set-buffer-multibyte nil) (set-buffer-multibyte t) (list m (marker-position m)))))
(save-current-buffer (let ((b (get-buffer-create "mb4"))) (set-buffer b) (insert "ab") (set-buffer-modified-p nil) (set-buffer-multibyte nil) (list (buffer-modified-p) buffer-undo-list (set-buffer-multibyte t) buffer-undo-list)))
(save-current-buffer (let ((b (get-buffer-create " mb5"))) (set-buffer b) (insert "abc") (narrow-to-region 2 3) (condition-case e (set-buffer-multibyte nil) (error e))))
(save-current-buffer (let ((b (get-buffer-create " mb6"))) (set-buffer b) (set-buffer-multibyte nil) (insert "é") (list (buffer-size) (buffer-string) (set-buffer-multibyte t) (buffer-size) (buffer-string) (set-buffer-multibyte nil) (set-buffer-multibyte 'any) (buffer-size) (buffer-string))))

;; other-buffer and barf-if-buffer-read-only
(save-current-buffer (set-buffer "b1") (list (buffer-live-p (other-buffer)) (eq (other-buffer) (current-buffer)) (eq (other-buffer (current-buffer)) (current-buffer)) (bufferp (other-buffer (current-buffer) t))))
(save-current-buffer (set-buffer "b1") (list (barf-if-buffer-read-only) (setq buffer-read-only t) (condition-case e (barf-if-buffer-read-only) (error e)) (condition-case e (barf-if-buffer-read-only 1) (error e)) (let ((inhibit-read-only t)) (barf-if-buffer-read-only)) (condition-case e (insert "x") (error e)) (condition-case e (barf-if-buffer-read-only 'x) (error e)) (setq buffer-read-only nil) (barf-if-buffer-read-only 1)))
(save-current-buffer (set-buffer "b1") (erase-buffer) (insert "ro") (setq buffer-read-only t) (list (condition-case e (insert "x") (error e)) (condition-case e (delete-region 1 2) (error e)) (condition-case e (erase-buffer) (error e)) (let ((inhibit-read-only t)) (insert "!") (buffer-string)) (progn (setq buffer-read-only nil) (buffer-string))))
(force-mode-line-update)
(force-mode-line-update t)

;; value< on buffers
(value< (get-buffer "b1") (get-buffer " hidden1"))
(value< (get-buffer " hidden1") (get-buffer "b1"))
(value< (get-buffer "b1") (get-buffer "b1"))
(let ((dead (get-buffer-create "dead1"))) (kill-buffer dead) (list (value< dead (get-buffer "b1")) (value< (get-buffer "b1") dead) (value< dead dead)))
(sort (list (get-buffer "b1") (get-buffer " hidden1") (get-buffer " *temp*")) #'value<)
