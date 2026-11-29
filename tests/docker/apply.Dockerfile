# Controller for apply-playbooks.sh: the compare image plus the collections the
# playbooks usually need (not part of ansible-core). Installed from Galaxy at
# build time; nothing is downloaded at run time.
#
#   docker build -f tests/docker/apply.Dockerfile -t ansible-lint-apply tests/docker
FROM ansible-lint-compare
RUN ansible-galaxy collection install community.general ansible.posix -p /opt/collections
ENV ANSIBLE_COLLECTIONS_PATH=/opt/collections
