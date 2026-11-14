namespace Shop.Core
{
    public class Repo
    {
        public void Add(User u) { u.Save(); Flush(); }  // @link Shop.Core/User.cs#Shop.Core.User, Shop.Core/Repo.cs#Shop.Core.Repo.Flush
        private void Flush() { }
    }
}
