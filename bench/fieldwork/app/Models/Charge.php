<?php

namespace App\Models;

use App\Models\Concerns\BelongsToTeam;
use Illuminate\Database\Eloquent\Model;

class Charge extends Model
{
    use BelongsToTeam;

    protected $guarded = [];
}
