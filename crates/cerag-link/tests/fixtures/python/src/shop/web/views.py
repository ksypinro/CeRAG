import os.path
import shop.core.store as st
from shop.core.store import default_store
from shop.core import models


def index():
    s = default_store()  # @link src/shop/core/store.py#default_store
    s.count()  # @cand src/shop/core/store.py#Store.count
    st.Store()  # @link src/shop/core/store.py#Store
    models.make_user("a")  # @link src/shop/core/models.py#make_user
    return os.path.join("a", "b")  # @none
