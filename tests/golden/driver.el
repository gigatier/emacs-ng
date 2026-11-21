;; Oracle-side driver: read FILE form by form, eval each with lexical
;; binding, print value or (ERR . error-object), one per line.
(let ((file (car command-line-args-left))
      (coding-system-for-write 'utf-8-unix))
  (with-temp-buffer
    (insert-file-contents file)
    (goto-char (point-min))
    (condition-case nil
        (while t
          (let ((form (read (current-buffer))))
            (condition-case err
                (prin1 (eval form t))
              (t (prin1 (cons 'ERR err))))
            (terpri)))
      (end-of-file nil))))
