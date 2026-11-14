class Entity:
    def save(self):
        return self.validate()  # @link src/shop/core/models.py#Entity.validate

    def validate(self):
        return True


class User(Entity):
    def validate(self):
        return len(self.name) > 0


def make_user(name):
    u = User()  # @link src/shop/core/models.py#User
    u.name = name
    return u
