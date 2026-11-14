from .models import User, make_user
from . import models


class Store:
    def add(self, name):
        user = make_user(name)  # @link src/shop/core/models.py#make_user
        user.save()  # @cand src/shop/core/models.py#Entity.save
        return models.User  # @link src/shop/core/models.py#User

    def count(self):
        return self.add("x")  # @link src/shop/core/store.py#Store.add


def default_store():
    return Store()  # @link src/shop/core/store.py#Store
