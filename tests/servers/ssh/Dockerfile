# OpenSSH (BSD) test fixture: one image, used as bastion and inner host.
FROM alpine:3.22
RUN apk add --no-cache openssh-server netcat-openbsd \
 && adduser -D -s /bin/sh redesk && echo 'redesk:redesk-test-only' | chpasswd \
 && ssh-keygen -A \
 && sed -i 's/^#\?AllowTcpForwarding.*/AllowTcpForwarding yes/; s/^#\?PasswordAuthentication.*/PasswordAuthentication yes/' /etc/ssh/sshd_config
EXPOSE 22
HEALTHCHECK --interval=2s --timeout=2s --retries=30 CMD nc -z 127.0.0.1 22
CMD ["/usr/sbin/sshd", "-D", "-e"]
