[
  "ADD" "ARG" "AS" "CMD" "COPY" "CROSS_BUILD" "ENTRYPOINT" "ENV" "EXPOSE" "FROM"
  "HEALTHCHECK" "LABEL" "MAINTAINER" "NONE" "ONBUILD" "RUN" "SHELL"
  "STOPSIGNAL" "USER" "VOLUME" "WORKDIR"
] @keyword

(comment) @comment
[(double_quoted_string) (single_quoted_string) (json_string) (heredoc_line)] @string
(escape_sequence) @string.escape
(variable) @variable
[(image_name) (image_alias)] @type
[(image_tag) (image_digest)] @constant
[(param) (mount_param)] @property
(expose_port) @number
