# Sourced before one-server.sh: gives the host a card of its own for the
# cluster, with a caller at its other end in a network namespace. A public port
# is taken where it arrives at the card, so a caller on the host itself, whose
# traffic never reaches a card, says nothing about it.
export CARD=out0 ADDR=198.51.100.1
sudo ip netns add caller
sudo ip link add "$CARD" type veth peer name eth0 netns caller
sudo ip addr add "$ADDR/24" dev "$CARD"
sudo ip link set "$CARD" up
sudo ip -n caller addr add 198.51.100.2/24 dev eth0
sudo ip -n caller link set lo up
sudo ip -n caller link set eth0 up
