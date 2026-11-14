using System;
using Shop.Core;
using U = Shop.Core.User;

namespace Shop.Web
{
    public class Controller
    {
        private readonly Repo repo = new Repo();  // @link Shop.Core/Repo.cs#Shop.Core.Repo

        public void Post(string name)
        {
            var u = User.Create(name);  // @link Shop.Core/User.cs#Shop.Core.User, Shop.Core/User.cs#Shop.Core.User.Create
            repo.Add(u);  // @link Shop.Web/Controller.cs#Shop.Web.Controller.repo @cand Shop.Core/Repo.cs#Shop.Core.Repo.Add
            U v = u;  // @link Shop.Core/User.cs#Shop.Core.User
            Console.WriteLine(name);  // @none
        }
    }
}
