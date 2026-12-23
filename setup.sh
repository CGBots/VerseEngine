#!/bin/bash

#installation de mongo
sudo apt-get install gnupg curl
# La clé est vérifiée avant de servir : elle doit être celle publiée par MongoDB (la même que dans le Dockerfile).
MONGO_KEY_FINGERPRINT=4B0752C1BCA238C0B4EE14DC41DE058A4E7DCA05
KEY="$(mktemp)"
curl -fsSL https://www.mongodb.org/static/pgp/server-8.0.asc -o "$KEY"
if ! gpg --show-keys --with-colons "$KEY" | grep -q "^fpr:::::::::${MONGO_KEY_FINGERPRINT}:"; then
  echo "Clé MongoDB inattendue : installation arrêtée." >&2
  exit 1
fi
sudo gpg --yes -o /usr/share/keyrings/mongodb-server-8.0.gpg --dearmor "$KEY"
echo "deb [ arch=amd64,arm64 signed-by=/usr/share/keyrings/mongodb-server-8.0.gpg ] https://repo.mongodb.org/apt/ubuntu noble/mongodb-org/8.0 multiverse" | sudo tee /etc/apt/sources.list.d/mongodb-org-8.0.list
sudo apt-get update
sudo apt-get install -y mongodb-org
sudo rm -rf /tmp/mongodb-27017.sock
sudo systemctl start mongod
sudo systemctl enable mongod

#installation de rust POUR WSL
# Paquet d'Ubuntu (signé) plutôt qu'un script pris sur le web.
sudo apt-get install -y rustup
rustup default stable

#installation de dépendances
sudo apt-get install gcc