;;; locals.el --- data.c/buffer.c buffer-local variables: make-variable-buffer-local, make-local-variable, kill-local-variable, binding swaps, let  -*- lexical-binding: t -*-

;; See buffers.el for the conventions.
(defalias 'undo-auto--undoable-change #'(lambda () nil))
(defvar kill-buffer-hook nil)
(defvar change-major-mode-hook nil)

;; a plain variable made automatically buffer-local
(progn (defvar lv-auto 'global) (make-variable-buffer-local 'lv-auto))
(list (local-variable-p 'lv-auto) (local-variable-if-set-p 'lv-auto) lv-auto (default-value 'lv-auto) (variable-binding-locus 'lv-auto) (boundp 'lv-auto))
(save-current-buffer (set-buffer (get-buffer-create " lv1")) (list lv-auto (local-variable-p 'lv-auto) (setq lv-auto 'local1) lv-auto (local-variable-p 'lv-auto) (default-value 'lv-auto) (eq (variable-binding-locus 'lv-auto) (current-buffer)) (buffer-local-value 'lv-auto (current-buffer)) (assq 'lv-auto (buffer-local-variables))))
(list lv-auto (local-variable-p 'lv-auto) (buffer-local-value 'lv-auto (get-buffer " lv1")) (buffer-local-value 'lv-auto (current-buffer)) (local-variable-p 'lv-auto (get-buffer " lv1")))
(save-current-buffer (set-buffer (get-buffer-create " lv2")) (list lv-auto (set-default 'lv-auto 'global2) lv-auto (default-value 'lv-auto) (buffer-local-value 'lv-auto (get-buffer " lv1")) (set-default 'lv-auto 'global3) lv-auto (buffer-local-value 'lv-auto (get-buffer " lv1"))))
(save-current-buffer (set-buffer (get-buffer " lv1")) (list lv-auto (kill-local-variable 'lv-auto) lv-auto (local-variable-p 'lv-auto) (kill-local-variable 'lv-auto) (assq 'lv-auto (buffer-local-variables))))
(make-variable-buffer-local 'lv-auto)
(condition-case e (make-variable-buffer-local 'nil) (error e))
(condition-case e (make-variable-buffer-local :kw) (error e))
(condition-case e (make-variable-buffer-local "x") (error e))
(condition-case e (make-variable-buffer-local 'most-positive-fixnum) (error e))
(progn (make-variable-buffer-local 'lv-unbound) (list (boundp 'lv-unbound) lv-unbound (default-value 'lv-unbound) (local-variable-p 'lv-unbound) (local-variable-if-set-p 'lv-unbound)))

;; make-local-variable: local only in the current buffer
(progn (defvar lv-man 'g) (list (local-variable-if-set-p 'lv-man) (local-variable-p 'lv-man)))
(save-current-buffer (set-buffer (get-buffer-create " lv3")) (list (make-local-variable 'lv-man) (local-variable-p 'lv-man) (local-variable-if-set-p 'lv-man) lv-man (setq lv-man 'l3) lv-man (default-value 'lv-man) (assq 'lv-man (buffer-local-variables)) (make-local-variable 'lv-man) lv-man))
(save-current-buffer (set-buffer (get-buffer-create " lv4")) (list lv-man (local-variable-p 'lv-man) (setq lv-man 'g2) lv-man (local-variable-p 'lv-man) (default-value 'lv-man) (buffer-local-value 'lv-man (get-buffer " lv3")) (buffer-local-value 'lv-man (current-buffer))))
(list lv-man (local-variable-p 'lv-man) (buffer-local-value 'lv-man (get-buffer " lv3")))
(progn (defvar lv-void) (list (make-local-variable 'lv-void) (local-variable-p 'lv-void) (boundp 'lv-void) (default-boundp 'lv-void) (condition-case e lv-void (error e)) (setq lv-void 1) lv-void (default-boundp 'lv-void) (condition-case e (default-value 'lv-void) (error e)) (kill-local-variable 'lv-void) (boundp 'lv-void)))
(condition-case e (make-local-variable 'most-positive-fixnum) (error e))
(condition-case e (make-local-variable 5) (error e))
(list (make-local-variable 'lv-plain-new) (boundp 'lv-plain-new) (local-variable-p 'lv-plain-new) (setq lv-plain-new 7) lv-plain-new (default-boundp 'lv-plain-new) (kill-local-variable 'lv-plain-new) (boundp 'lv-plain-new))
(list (kill-local-variable 'never-local-var) (kill-local-variable 'car) (local-variable-p 'car) (local-variable-if-set-p 'car) (variable-binding-locus 'car) (condition-case e (kill-local-variable 1) (error e)))

;; built-in (DEFVAR_LISP) variables made buffer-local: forwarding
(list (local-variable-if-set-p 'case-fold-search) (local-variable-p 'case-fold-search) case-fold-search (default-value 'case-fold-search) (variable-binding-locus 'case-fold-search))
(save-current-buffer (set-buffer (get-buffer-create " lv5")) (list (setq case-fold-search nil) case-fold-search (local-variable-p 'case-fold-search) (default-value 'case-fold-search) (variable-binding-locus 'case-fold-search) (save-current-buffer (set-buffer (get-buffer-create " lv6")) (list case-fold-search (local-variable-p 'case-fold-search))) case-fold-search (kill-local-variable 'case-fold-search) case-fold-search (local-variable-p 'case-fold-search)))
(list case-fold-search (local-variable-p 'case-fold-search))
(save-current-buffer (set-buffer (get-buffer-create " lv7")) (list (make-local-variable 'print-length) print-length (setq print-length 3) print-length (default-value 'print-length) (prin1-to-string '(1 2 3 4 5)) (save-current-buffer (set-buffer (get-buffer " lv6")) (list print-length (prin1-to-string '(1 2 3 4 5)))) (prin1-to-string '(1 2 3 4 5)) (kill-local-variable 'print-length) print-length))
(list print-length (local-variable-p 'print-length) (local-variable-if-set-p 'print-length))
(save-current-buffer (set-buffer (get-buffer-create " lv8")) (list (make-local-variable 'print-escape-newlines) (setq print-escape-newlines t) (prin1-to-string "a\nb") (save-current-buffer (set-buffer (get-buffer " lv6")) (prin1-to-string "a\nb")) (prin1-to-string "a\nb") (let ((print-escape-newlines nil)) (prin1-to-string "a\nb")) (prin1-to-string "a\nb") (kill-local-variable 'print-escape-newlines) (prin1-to-string "a\nb")))
(condition-case e (progn (make-local-variable 'gc-cons-threshold) (setq gc-cons-threshold 'x)) (error (prog1 e (kill-local-variable 'gc-cons-threshold))))
(save-current-buffer (set-buffer (get-buffer-create " lv9")) (list (make-local-variable 'max-lisp-eval-depth) (setq max-lisp-eval-depth 5000) max-lisp-eval-depth (default-value 'max-lisp-eval-depth) (save-current-buffer (set-buffer (get-buffer " lv6")) max-lisp-eval-depth) max-lisp-eval-depth (kill-local-variable 'max-lisp-eval-depth) max-lisp-eval-depth))
(list (local-variable-if-set-p 'lexical-binding) (local-variable-p 'lexical-binding) lexical-binding (default-value 'lexical-binding))
(save-current-buffer (set-buffer (get-buffer-create " lv10")) (list lexical-binding (setq lexical-binding t) (local-variable-p 'lexical-binding) (default-value 'lexical-binding) (buffer-local-value 'lexical-binding (get-buffer " lv6"))))
(list (local-variable-if-set-p 'deactivate-mark) (local-variable-p 'deactivate-mark) (save-current-buffer (set-buffer (get-buffer-create " lv11")) (list (local-variable-p 'deactivate-mark) (insert "x") (local-variable-p 'deactivate-mark) deactivate-mark (default-value 'deactivate-mark))))

;; let-binding buffer-local variables
(progn (defvar lv-let 'g) (make-variable-buffer-local 'lv-let) nil)
(save-current-buffer (set-buffer (get-buffer-create " lv12")) (list (let ((lv-let 'bound)) (list lv-let (local-variable-p 'lv-let) (default-value 'lv-let) (buffer-local-value 'lv-let (get-buffer " lv6")))) lv-let (local-variable-p 'lv-let) (default-value 'lv-let)))
(save-current-buffer (set-buffer (get-buffer-create " lv13")) (setq lv-let 'local13) (list (let ((lv-let 'bound)) (list lv-let (local-variable-p 'lv-let) (default-value 'lv-let) (buffer-local-value 'lv-let (get-buffer " lv6")))) lv-let (local-variable-p 'lv-let) (default-value 'lv-let)))
(save-current-buffer (set-buffer (get-buffer " lv13")) (list (let ((lv-let 'bound)) (save-current-buffer (set-buffer (get-buffer " lv12")) (list lv-let (setq lv-let 'set-in-12) lv-let (local-variable-p 'lv-let)))) lv-let (buffer-local-value 'lv-let (get-buffer " lv12")) (default-value 'lv-let)))
(save-current-buffer (set-buffer (get-buffer " lv12")) (list lv-let (local-variable-p 'lv-let) (kill-local-variable 'lv-let) lv-let))
(save-current-buffer (set-buffer (get-buffer " lv12")) (list (let ((lv-let 'bound)) (setq lv-let 'set-inside-let) (list lv-let (local-variable-p 'lv-let) (default-value 'lv-let))) lv-let (local-variable-p 'lv-let) (default-value 'lv-let)))
(save-current-buffer (set-buffer (get-buffer " lv12")) (list (let ((lv-let 'bound)) (make-local-variable 'lv-let) (list lv-let (local-variable-p 'lv-let) (default-value 'lv-let))) lv-let (local-variable-p 'lv-let) (default-value 'lv-let) (kill-local-variable 'lv-let)))
(save-current-buffer (set-buffer (get-buffer " lv13")) (list (condition-case e (let ((lv-let 'bound)) (signal 'error '("x"))) (error (list e lv-let))) (catch 'tag (let ((lv-let 'bound)) (throw 'tag lv-let))) lv-let))
(save-current-buffer (set-buffer (get-buffer " lv13")) (let ((b (get-buffer-create " lv14"))) (list (let ((lv-let 'bound)) (set-buffer b) (setq lv-let 'in14) (kill-buffer b) lv-let) (buffer-live-p (current-buffer)) lv-let)))
(save-current-buffer (set-buffer (get-buffer " lv13")) (list (let ((case-fold-search nil)) (list case-fold-search (local-variable-p 'case-fold-search) (save-current-buffer (set-buffer (get-buffer " lv6")) case-fold-search))) case-fold-search (local-variable-p 'case-fold-search)))
(save-current-buffer (set-buffer (get-buffer " lv13")) (setq case-fold-search nil) (list (let ((case-fold-search 'bound)) (list case-fold-search (default-value 'case-fold-search) (save-current-buffer (set-buffer (get-buffer " lv6")) case-fold-search))) case-fold-search (default-value 'case-fold-search) (kill-local-variable 'case-fold-search) case-fold-search))
(save-current-buffer (set-buffer (get-buffer " lv13")) (list (let ((lv-man 'bound)) (list lv-man (local-variable-p 'lv-man) (default-value 'lv-man))) lv-man (let ((lv-man 'b2)) (make-local-variable 'lv-man) (setq lv-man 'l) (list lv-man (default-value 'lv-man))) lv-man (local-variable-p 'lv-man) (default-value 'lv-man) (kill-local-variable 'lv-man)))

;; makunbound, setq-default, default-boundp with locals
(save-current-buffer (set-buffer (get-buffer-create " lv15")) (setq lv-auto 'l15) (list (makunbound 'lv-auto) (boundp 'lv-auto) (local-variable-p 'lv-auto) (default-boundp 'lv-auto) (default-value 'lv-auto) (condition-case e lv-auto (error e)) (save-current-buffer (set-buffer (get-buffer " lv6")) (list (boundp 'lv-auto) lv-auto)) (setq lv-auto 'again) lv-auto (kill-local-variable 'lv-auto) lv-auto))
(progn (set-default 'lv-auto 'gdef) (list lv-auto (default-value 'lv-auto) (buffer-local-value 'lv-auto (get-buffer " lv15"))))
(save-current-buffer (set-buffer (get-buffer-create " lv16")) (make-local-variable 'case-fold-search) (list (makunbound 'case-fold-search) (boundp 'case-fold-search) case-fold-search (local-variable-p 'case-fold-search) (save-current-buffer (set-buffer (get-buffer " lv6")) (list (boundp 'case-fold-search) case-fold-search)) (setq case-fold-search t) case-fold-search (kill-local-variable 'case-fold-search) case-fold-search (default-value 'case-fold-search)))
(list case-fold-search (default-value 'case-fold-search) (boundp 'case-fold-search))

;; buffer-local-variables, kill-all-local-variables, permanent locals
(save-current-buffer (set-buffer (get-buffer-create " lv17")) (setq lv-auto 1) (make-local-variable 'lv-man) (setq lv-man 2) (setq fill-column 55) (list (assq 'lv-auto (buffer-local-variables)) (assq 'lv-man (buffer-local-variables)) (assq 'fill-column (buffer-local-variables)) (let ((l (buffer-local-variables))) (nthcdr (- (length l) 2) l)) (buffer-local-value 'lv-man (current-buffer)) (condition-case e (buffer-local-value 'lv-void (current-buffer)) (error e))))
(save-current-buffer (set-buffer (get-buffer " lv17")) (list (kill-all-local-variables) lv-auto lv-man fill-column (local-variable-p 'lv-auto) (local-variable-p 'lv-man) (local-variable-p 'fill-column) major-mode mode-name (mapcar #'car (buffer-local-variables))))
(progn (defvar lv-perm 'gp) (make-variable-buffer-local 'lv-perm) (put 'lv-perm 'permanent-local t) nil)
(save-current-buffer (set-buffer (get-buffer-create " lv18")) (setq lv-perm 'lp lv-auto 'la) (list (kill-all-local-variables) lv-perm lv-auto (local-variable-p 'lv-perm) (local-variable-p 'lv-auto) (kill-all-local-variables t) lv-perm (local-variable-p 'lv-perm)))
(progn (defvar lv-hook nil) (make-variable-buffer-local 'lv-hook) (put 'lv-hook 'permanent-local 'permanent-local-hook) (put 'lv-keep 'permanent-local-hook t) nil)
(save-current-buffer (set-buffer (get-buffer-create " lv19")) (setq lv-hook '(lv-drop lv-keep t lv-drop2)) (list (kill-all-local-variables) lv-hook (local-variable-p 'lv-hook) (setq lv-hook 'not-a-list) (kill-all-local-variables) lv-hook (setq lv-hook '(lv-drop)) (kill-all-local-variables) lv-hook (local-variable-p 'lv-hook)))
(save-current-buffer (set-buffer (get-buffer-create " lv20")) (let ((log nil)) (let ((change-major-mode-hook (list #'(lambda () (setq log (cons (list (buffer-name) lv-auto) log)))))) (setq lv-auto 'before) (kill-all-local-variables) (list log lv-auto))))
(save-current-buffer (set-buffer (get-buffer-create " lv21")) (setq truncate-lines t buffer-file-coding-system 'utf-8 fill-column 11) (list (kill-all-local-variables) truncate-lines buffer-file-coding-system fill-column (local-variable-p 'truncate-lines) (local-variable-p 'fill-column) (kill-all-local-variables t) truncate-lines (local-variable-p 'truncate-lines)))
(save-current-buffer (set-buffer (get-buffer-create " lv22")) (setq lv-auto 'x) (setq case-fold-search nil) (let ((before (buffer-local-value 'lv-auto (current-buffer)))) (kill-buffer (current-buffer)) (list before lv-auto case-fold-search (local-variable-p 'lv-auto))))
(list lv-auto (local-variable-p 'lv-auto) case-fold-search)

;; variable watchers on locals
(progn (defvar lv-w 0) (make-variable-buffer-local 'lv-w) (let ((log nil)) (add-variable-watcher 'lv-w #'(lambda (sym newval op where) (setq log (cons (list sym newval op (null (null where))) log)))) (save-current-buffer (set-buffer (get-buffer-create " lv23")) (setq lv-w 1) (setq lv-w 2) (let ((lv-w 3)) nil) (kill-local-variable 'lv-w) (set-default 'lv-w 9) (setq lv-w 4) (kill-all-local-variables)) (nreverse log)))

;; aliases and errors
(progn (defvar lv-base 'b) (defvaralias 'lv-alias 'lv-base) (make-variable-buffer-local 'lv-alias) (list (local-variable-if-set-p 'lv-base) (local-variable-if-set-p 'lv-alias) (save-current-buffer (set-buffer (get-buffer-create " lv24")) (setq lv-alias 'l) (list lv-alias lv-base (local-variable-p 'lv-base) (local-variable-p 'lv-alias) (default-value 'lv-alias) (buffer-local-value 'lv-alias (current-buffer)) (assq 'lv-base (buffer-local-variables)))) lv-base))
(condition-case e (defvaralias 'lv-alias2 'lv-auto) (error e))
(progn (defvar lv-base2 'b2) (make-variable-buffer-local 'lv-base2) (condition-case e (defvaralias 'lv-base2 'lv-base) (error e)))
(condition-case e (local-variable-p 'lv-auto 'x) (error e))
(condition-case e (buffer-local-value 'lv-auto "x") (error e))
(condition-case e (variable-binding-locus 3) (error e))
(condition-case e (variable-binding-locus 'lv-nonexistent-xyz) (error e))
(variable-binding-locus 'lv-base)
