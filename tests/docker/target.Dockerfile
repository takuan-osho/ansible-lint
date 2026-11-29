# Target host for apply-playbooks.sh: a RHEL-compatible system with Python and
# sshd. Packages the playbooks might need are installed at build time, because
# the test network is internal and has no route to the outside.
#
#   docker build -f tests/docker/target.Dockerfile -t ansible-lint-target tests/docker
FROM almalinux:9
RUN dnf -y install python3 openssh-server sudo git rpm findutils procps-ng which iproute \
 && dnf clean all \
 && ssh-keygen -A \
 && mkdir -p /root/.ssh /run/sshd \
 && chmod 700 /root/.ssh
EXPOSE 22
CMD ["/usr/sbin/sshd", "-D", "-e"]
